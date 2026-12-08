//! The calls of a backend at the start and the end of each model and Git
//! request, and the routes that they name.

mod request;
mod route;

pub use self::request::{RequestEnd, RequestHooks, RequestId, RequestRefusal, RequestStart};
pub use self::route::Route;
