//! The fixed warning messages emitted by the gateway.

use tracing::callsite::{DefaultCallsite, Identifier};
use tracing::dispatcher;
use tracing::field::FieldSet;
use tracing::level_filters::{LevelFilter, STATIC_MAX_LEVEL};
use tracing::metadata::Kind;
use tracing::{Event, Level, Metadata};

static CALLSITE: DefaultCallsite = DefaultCallsite::new(&META);
static META: Metadata<'static> = Metadata::new(
    concat!("event ", file!(), ":", line!()),
    module_path!(),
    Level::WARN,
    Some(file!()),
    Some(line!()),
    Some(module_path!()),
    FieldSet::new(&["message"], Identifier(&CALLSITE)),
    Kind::EVENT,
);

/// A warning whose message carries no request or login details.
pub(crate) enum Warning {
    /// A store returned a login record that the gateway could not use.
    InvalidLoginRecord,
    /// A login store operation failed.
    LoginStoreFailed,
    /// An idle login refresh failed.
    LoginRefreshFailed,
    /// The file login store received a provider refusal.
    LoginRefused,
    /// The login store could not record a provider refusal.
    LoginRefusalReportFailed,
    /// Saving rotated credentials failed.
    RotationSaveFailed,
    /// Shutdown discarded a superseded rotation.
    RotationDiscardedAtShutdown,
    /// The last attempt to save a rotation failed at shutdown.
    RotationSaveFailedAtShutdown,
    /// The gateway could read only part of an answer's usage.
    IncompleteUsage,
    /// The sink could not record an answer's usage.
    UsageRecordFailed,
}

impl Warning {
    /// Log a fixed message with no additional fields.
    pub(crate) fn log(self) {
        if Level::WARN > STATIC_MAX_LEVEL || Level::WARN > LevelFilter::current() {
            return;
        }
        let interest = CALLSITE.interest();
        if interest.is_never()
            || (!interest.is_always()
                && !dispatcher::get_default(|dispatch| dispatch.enabled(&META)))
        {
            return;
        }

        let message = match self {
            Self::InvalidLoginRecord => "Login store returned an invalid record",
            Self::LoginStoreFailed => "Login store operation failed",
            Self::LoginRefreshFailed => "Could not refresh a login",
            Self::LoginRefused => "A provider refused a login",
            Self::LoginRefusalReportFailed => "Could not report a refused login",
            Self::RotationSaveFailed => "Could not save rotated OAuth credentials",
            Self::RotationDiscardedAtShutdown => {
                "Discarded rotated OAuth credentials before shutdown"
            }
            Self::RotationSaveFailedAtShutdown => {
                "Could not save rotated OAuth credentials before shutdown"
            }
            Self::IncompleteUsage => "Could not read the complete usage of a model answer",
            Self::UsageRecordFailed => "Could not record the usage of a model answer",
        };
        Event::dispatch(
            &META,
            &META
                .fields()
                .value_set_all(&[Some(&format_args!("{message}"))]),
        );
    }
}
