use laravel::prelude::*;

use crate::http::handlers::dashboard;

pub fn routes(route: &mut Router) {
    route.get("/", dashboard::index);
    route.get("/runs/{run}", dashboard::run);
    route.get("/runs/{run}/tickets/{task}", dashboard::ticket);
    route.get("/runs/{run}/tickets/{task}/steps/{step}", dashboard::transcript);

    route.fallback(async || laravel::abort(404));
}
