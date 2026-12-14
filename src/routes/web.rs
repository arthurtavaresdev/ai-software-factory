use laravel::prelude::*;

use crate::http::handlers::{comments, dashboard, tasks};

pub fn routes(route: &mut Router) {
    route.get("/", dashboard::index);
    route.get("/tasks", tasks::index);
    route.post("/runs", tasks::start);
    route.get("/runs/{run}", dashboard::run);
    route.get("/runs/{run}/tickets/{task}", dashboard::ticket);
    route.get("/runs/{run}/tickets/{task}/steps/{step}", dashboard::transcript);
    route.get("/runs/{run}/tickets/{task}/comments", comments::index);
    route.post("/runs/{run}/tickets/{task}/comments", comments::start);
    route.get(
        "/runs/{run}/tickets/{task}/comments/steps/{step}",
        dashboard::comments_transcript,
    );

    route.fallback(async || laravel::abort(404));
}
