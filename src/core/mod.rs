use actix::prelude::*;

#[derive(Message)]
#[rtype(result = "()")]
struct NewTask(usize);

struct CoreActor {
    count: usize,
}
impl Actor for CoreActor {
    type Context = Context<Self>;
    fn started(&mut self, ctx: &mut Self::Context) {
        let fut = async move {}.into_actor(self);
        ctx.wait(fut);
    }
}
impl Handler<Ping> for CoreActor {
    type Result = usize;
    fn handle(&mut self, msg: Ping, _: &mut Context<Self>) -> Self::Result {
        self.count += msg.0;
        self.count
    }
}
