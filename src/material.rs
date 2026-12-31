//! 窗口背景材质与标题栏行为：Windows 11 使用真正的实时亚克力模糊（Acrylic，
//! `window-vibrancy`），Windows 10 也由该库回退到兼容实现；其他平台或版本不支持的场合
//! 自动回退到主题纯色背景。

#[cfg(target_os = "windows")]
mod imp {
    use cpui::Ui;
    use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::cell::Cell;
    use std::mem::size_of;
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetClientRect, GetWindowLongW, GetWindowRect, HTCAPTION, SWP_NOACTIVATE,
        SWP_NOZORDER, SetWindowLongW, SetWindowPos, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
        WS_MAXIMIZEBOX,
    };
    use windows::core::{s, w};
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    const SUBCLASS_ID: usize = 0x4644;
    const TITLEBAR_HEIGHT: f32 = 36.0;
    /// 右侧三个 32px 图标按钮，左侧其余标题栏作为拖动区域。
    const CAPTION_ZONE: f32 = 96.0;

    #[repr(C)]
    struct AccentPolicy {
        state: u32,
        flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }

    #[repr(C)]
    struct CompositionAttribData {
        attrib: u32,
        data: *mut core::ffi::c_void,
        size: usize,
    }

    // CPUI 在 Windows 上以 `WS_EX_LAYERED` + `UpdateLayeredWindow` 呈现透明窗口，而 DWM 系统
    // 背景（`DWMWA_SYSTEMBACKDROP_TYPE`）不支持分层窗口，因此这里用 Windows 10 起就存在的
    // `SetWindowCompositionAttribute` 亚克力模糊；不可用时再交给 `window-vibrancy` 按系统版本回退。
    type SwcaFn = unsafe extern "system" fn(HWND, *mut CompositionAttribData) -> i32;

    fn swca_fn() -> Option<SwcaFn> {
        static PROC: OnceLock<Option<SwcaFn>> = OnceLock::new();
        *PROC.get_or_init(|| {
            // SAFETY: 模块名与符号名都是静态 NUL 结尾字符串；user32 随本进程一起加载。
            unsafe {
                let module = GetModuleHandleW(w!("user32.dll")).ok()?;
                let addr = GetProcAddress(module, s!("SetWindowCompositionAttribute"))?;
                Some(std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    SwcaFn,
                >(addr))
            }
        })
    }

    fn apply_swca_acrylic(hwnd: HWND, dark: bool) -> bool {
        let Some(swca) = swca_fn() else {
            return false;
        };
        let tint = if dark {
            // ABGR：深色 60% 暖灰染色。
            0x99202020u32
        } else {
            // ABGR：浅色 60% 亮灰染色。
            0x99F3F3F3u32
        };
        let mut policy = AccentPolicy {
            state: 4, // ACCENT_ENABLE_ACRYLICBLURBEHIND
            flags: 2, // 让整个客户区都应用模糊
            gradient_color: tint,
            animation_id: 0,
        };
        let mut data = CompositionAttribData {
            attrib: 19, // WCA_ACCENT_POLICY
            data: (&mut policy as *mut AccentPolicy).cast(),
            size: size_of::<AccentPolicy>(),
        };
        // SAFETY: `hwnd` 有效，`data` 指向栈上合法的 ACCENT_POLICY。
        unsafe { swca(hwnd, &mut data) != 0 }
    }

    thread_local! {
        static APPLIED: Cell<Option<(isize, bool)>> = const { Cell::new(None) };
        /// 自绘标题栏的手动最大化状态：保存最大化前的窗口矩形。
        static MANUAL_MAX: Cell<Option<(isize, RECT)>> = const { Cell::new(None) };
    }

    /// Windows 11（build 22000 及以上）支持系统级半透明材质。
    pub fn mica_supported() -> bool {
        static SUPPORTED: OnceLock<bool> = OnceLock::new();
        *SUPPORTED.get_or_init(|| {
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
                .ok()
                .and_then(|key| key.get_value::<String, _>("CurrentBuildNumber").ok())
                .and_then(|build| build.trim().parse::<u32>().ok())
                .is_some_and(|build| build >= 22000)
        })
    }

    /// 给主窗口应用实时亚克力模糊背景、圆角与深浅色状态。
    pub fn apply(ui: &mut Ui<'_>, dark: bool) {
        let Ok(handle) = ui.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return;
        };
        let raw = win32.hwnd.get();
        if APPLIED.with(Cell::get) == Some((raw, dark)) {
            return;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let dark_value = i32::from(dark);
        let corners = DWMWCP_ROUND;
        // SAFETY: `hwnd` 是当前窗口的有效句柄，指针指向本函数栈上的有效值。
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_value as *const i32 as *const core::ffi::c_void,
                size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corners as *const DWM_WINDOW_CORNER_PREFERENCE as *const core::ffi::c_void,
                size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            // 无边框透明窗口走系统最大化会变成白屏；移除系统最大化样式，最大化由应用自己
            // 用 SetWindowPos 铺满工作区实现。
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if style & WS_MAXIMIZEBOX.0 != 0 {
                SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_MAXIMIZEBOX.0) as i32);
            }
            // 让系统处理标题栏拖动，并由我们拦截双击，避免 CPUI 直接调用系统最大化。
            let _ = SetWindowSubclass(hwnd, Some(main_subclass), SUBCLASS_ID, 0);
        }
        // 现成库处理非分层窗口或旧系统上的差异：Windows 11 22523+ 使用 DWM
        // `DWMSBT_TRANSIENTWINDOW`，旧版本使用 SetWindowCompositionAttribute 的亚克力实现。
        if !apply_swca_acrylic(hwnd, dark) {
            let _ = window_vibrancy::apply_acrylic(&*ui, None);
        }
        APPLIED.with(|state| state.set(Some((raw, dark))));
    }

    fn hwnd_of(ui: &Ui<'_>) -> Option<HWND> {
        match ui.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(win32) => Some(HWND(win32.hwnd.get() as *mut core::ffi::c_void)),
            _ => None,
        }
    }

    fn point_in_drag_region(hwnd: HWND, lparam: LPARAM) -> bool {
        let x = (lparam.0 & 0xffff) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
        let mut pt = POINT { x, y };
        // SAFETY: `hwnd` 有效，`pt` 是栈上值。
        unsafe {
            let _ = ScreenToClient(hwnd, &mut pt);
            let mut rc = RECT::default();
            if GetClientRect(hwnd, &mut rc).is_err() {
                return false;
            }
            let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
            let title_h = (TITLEBAR_HEIGHT * scale).round() as i32;
            let caption_w = (CAPTION_ZONE * scale).round() as i32;
            pt.y >= 0 && pt.y < title_h && pt.x >= 0 && pt.x < rc.right - caption_w
        }
    }

    // SAFETY: 子类过程只调用 Win32 窗口 API，并总是把不处理的消息交回原窗口过程。
    unsafe extern "system" fn main_subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid: usize,
        _refdata: usize,
    ) -> LRESULT {
        match msg {
            WM_NCHITTEST => {
                if point_in_drag_region(hwnd, lparam) {
                    LRESULT(HTCAPTION as isize)
                } else {
                    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
                }
            }
            WM_NCLBUTTONDBLCLK => {
                if point_in_drag_region(hwnd, lparam) {
                    toggle_maximize_hwnd(hwnd);
                    LRESULT(0)
                } else {
                    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
                }
            }
            WM_NCDESTROY => unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(main_subclass), uid);
                DefSubclassProc(hwnd, msg, wparam, lparam)
            },
            _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
        }
    }

    fn toggle_maximize_hwnd(hwnd: HWND) {
        let raw = hwnd.0 as isize;
        if let Some((win, rect)) = MANUAL_MAX.with(Cell::get)
            && win == raw
        {
            // SAFETY: 保存的矩形来自同一个有效窗口，指针参数为空。
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            MANUAL_MAX.with(|state| state.set(None));
            return;
        }
        let mut rect = RECT::default();
        // SAFETY: `hwnd` 有效，`rect`、`info` 是栈上有效值。
        unsafe {
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return;
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let work = info.rcWork;
            if SetWindowPos(
                hwnd,
                None,
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .is_ok()
            {
                MANUAL_MAX.with(|state| state.set(Some((raw, rect))));
            }
        }
    }

    /// 当前窗口是否处于自绘标题栏的最大化状态。
    pub fn is_maximized(ui: &Ui<'_>) -> bool {
        let Some(hwnd) = hwnd_of(ui) else {
            return false;
        };
        let raw = hwnd.0 as isize;
        MANUAL_MAX.with(|state| matches!(state.get(), Some((win, _)) if win == raw))
    }

    /// 切换最大化：铺满当前显示器工作区，或恢复到最大化前的位置与大小。
    pub fn toggle_maximize(ui: &mut Ui<'_>) {
        if let Some(hwnd) = hwnd_of(ui) {
            toggle_maximize_hwnd(hwnd);
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use cpui::Ui;

    pub fn mica_supported() -> bool {
        false
    }

    pub fn apply(_ui: &mut Ui<'_>, _dark: bool) {}

    pub fn is_maximized(_ui: &Ui<'_>) -> bool {
        false
    }

    pub fn toggle_maximize(_ui: &mut Ui<'_>) {}
}

pub use imp::{apply, is_maximized, mica_supported, toggle_maximize};
