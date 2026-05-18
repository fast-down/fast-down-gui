struct Ping(usize);
impl Message for Ping {
    type Result = usize;
}

struct MyActor {
    count: usize,
}
impl Actor for MyActor {
    type Context = Context<Self>;
}
impl Handler<Ping> for MyActor {
    type Result = usize;
    fn handle(&mut self, msg: Ping, _: &mut Context<Self>) -> Self::Result {
        self.count += msg.0;
        self.count
    }
}
