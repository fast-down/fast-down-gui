<div align="center">
<h1>fast-down: 高性能多线程下载器</h1>

<h3>极速下载 · 超强重试 · 断点续传 · 增量续传</h3>

<p>
   <img src="https://img.shields.io/badge/Build with-Rust-DEA584?style=flat&logo=rust&logoColor=white" alt="Rust">
   <img src="https://img.shields.io/badge/Arch-x86__64%2C%20x86%2C%20ARM64-blue" alt="Hardware">
   <img src="https://img.shields.io/badge/OS-Windows%2C%20macOS%2C%20Linux-orange" alt="Hardware">
   <br>
   <img src="https://img.shields.io/badge/license-MIT-green" alt="License">
   <img src="https://img.shields.io/github/last-commit/fast-down/gui/main" alt="Last commit">
   <img src="https://github.com/fast-down/gui/workflows/Test/badge.svg" alt="Test">
   <img src="https://img.shields.io/crates/v/fast-down-gui.svg" alt="Latest version">
   <br>
   <a href="https://fd.s121.top/"><img src="https://img.shields.io/badge/Website-fd.s121.top-blue?style=flat&logo=google-chrome&logoColor=white" alt="Website"></a>
<a href="https://dc.vacu.top/"><img src="https://img.shields.io/badge/Discord-Online-5865F2.svg?logo=discord&logoColor=white" alt="Discord"></a>
</p>

</div>

![gui 界面](https://fd.s121.top/gui.png)

**[访问官网](https://fd.s121.top/)**

## 架构

`fast-down-gui` 是 [`fast-down-api`](../core/crates/fast-down-api) 之上的一层薄壳，
只负责「清单 + 展示」，引擎工作全部交给 API crate：

- **`fast-down-api`** 提供三件套：`State`（解析 + 探测，零副作用）、`Queue`
  （限并发的运行时调度）、`Event`/`QueueEvent`（进度与生命周期事件）。
  `.fd` 是续传进度的唯一真相，由引擎读写。
- **清单（`data/tasks.toml`）** 是 GUI 拥有的持久化任务列表。关键不变量：
  **`url` 恒存，`fd_path` 可选**。`.fd` 在完成时会被引擎删除，只存 `fd_path`
  无法区分「已完成 / 被删 / 损坏」；恒存 `url` 永远能兜底重建。
- **运行时**（`src/core/`）：`App` 维护队列与清单，`LiveTask` 是任务的纯数据视图。
  队列事件由后台 Tokio 任务消费并写入 `Arc<Mutex<SharedState>>`，再通过 CPUI 的
  `Waker` 唤醒界面线程重绘。界面层在 `src/gui/`，使用本地 CPUI 框架（纯 CPU 渲染），
  包含主窗口、设置窗口、置顶任务对话框与日志窗口。

### 启动对账

以 `tasks.toml` 为准，逐条判定：

| 条件 | 结果 |
| --- | --- |
| 有 `fd_path` 且 `.fd` 存在 | 可续传（状态置为已暂停） |
| 有 `fd_path` 但 `.fd` 不在、且最终文件存在 | 已完成 |
| 有 `fd_path` 但 `.fd` 不在、最终文件也不在 | 待下载 |
| 无 `fd_path` | 待下载 |

清单之外、磁盘上却有 `.fd` 的任务会被兜底收养（清理路径的 `\\?\` 前缀后去重）。

### 退出

点退出时：先落盘一次清单（记录运行中任务的 `fd_path`）→ `Queue::shutdown()`
（取消运行中任务并等它们把 `.part`/`.fd` 刷盘；等待中的任务静默丢弃）→ 把运行中
状态落为已暂停 → 再落盘一次 → 退出。下次启动即可从 `.fd` 续传。

## 开发

```sh
cargo run                     # 运行
cargo test                    # 单元测试
cargo clippy --all-targets -- -D warnings
```

- **端到端测试**：`pwsh -File e2e-downloads/e2e-final.ps1`。它启动一个本地限速
  HTTP 服务器（`e2e-server.py`，支持 Range），覆盖「IPC 添加→完成并校验内容、
  下载中暂停→`.fd` 保留、重启续传→完成、下载中退出→优雅关停」四条路径。

## 特性

- **⚡️ 极速下载**  
  自研 [fast-steal](https://github.com/fast-down/fast-steal) 任务窃取算法，实测下载速度是 NDM 的 **2.43 倍**
- **🔄 超强重试**  
  下载时，切换 WiFi、关闭 WiFi、切换代理，都能保证**文件内容正确**
- **⛓️‍💥 断点续传**  
  下到一半**随时暂停**，之后还能**继续传输**
- **⛓️‍💥 增量续传**  
  服务器日志今天下载完成，明天又多了 1000 行，增量续传功能实现**只传输新增的 1000 行**
- **💰 开源免费**  
  所有代码全部公开，由 [share121](https://github.com/share121)、[Cyan](https://github.com/CyanChanges) 与其他贡献者一起维护
- **💻 跨平台**

## 下载

| 架构  | Windows   | Linux     | Mac OS    |
| ----- | --------- | --------- | --------- |
| 64 位 | [下载][1] | [下载][2] | [下载][3] |
| 32 位 | [下载][4] | [下载][8] | ❌ 不支持 |
| Arm64 | [下载][5] | [下载][6] | [下载][7] |

[1]: https://fast-down-update.s121.top/gui/download/latest/windows/64bit
[2]: https://fast-down-update.s121.top/gui/download/latest/linux/64bit
[3]: https://fast-down-update.s121.top/gui/download/latest/macos/64bit
[4]: https://fast-down-update.s121.top/gui/download/latest/windows/32bit
[5]: https://fast-down-update.s121.top/gui/download/latest/windows/arm64
[6]: https://fast-down-update.s121.top/gui/download/latest/linux/arm64
[7]: https://fast-down-update.s121.top/gui/download/latest/macos/arm64
[8]: https://fast-down-update.s121.top/gui/download/latest/linux/32bit
