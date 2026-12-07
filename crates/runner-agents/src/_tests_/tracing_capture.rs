//! Capture tracing events for process lifecycle assertions.

use std::fmt::Debug;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use tracing::dispatcher::{self, DefaultGuard};
use tracing::field::{Field, Visit};
use tracing::{Dispatch, Event, Level, Subscriber};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};

/// Keep a second dispatcher registered so the first callsite registration checks the capturing thread's interest even when another thread logs first.
static IDLE_DISPATCH: OnceLock<Dispatch> = OnceLock::new();

#[derive(Clone, Default)]
pub(crate) struct Capture(Arc<Mutex<Vec<(Level, Fields)>>>);

impl Capture {
    pub(crate) fn install(&self) -> DefaultGuard {
        dispatcher::set_default(&self.dispatcher())
    }

    fn dispatcher(&self) -> Dispatch {
        IDLE_DISPATCH
            .get_or_init(|| Dispatch::new(tracing_subscriber::registry().with(LevelFilter::OFF)));
        Dispatch::new(tracing_subscriber::registry().with(self.clone()))
    }

    pub(crate) fn events(&self) -> MutexGuard<'_, Vec<(Level, Fields)>> {
        self.0.lock().unwrap()
    }
}

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.events().push((*event.metadata().level(), fields));
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Fields(pub(crate) Vec<(String, String)>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }
}
