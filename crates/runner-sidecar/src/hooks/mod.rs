//! The calls of a backend at the start and the end of each model and Git
//! request, and the routes that they name.

mod admission;
mod request;
mod route;

pub(crate) use self::admission::{Reply, admit};
pub use self::request::{RequestEnd, RequestHooks, RequestId, RequestRefusal, RequestStart};
pub use self::route::Route;
