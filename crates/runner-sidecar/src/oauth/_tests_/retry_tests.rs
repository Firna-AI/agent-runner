//! A pending credential save releases its rotation right on each terminal path.

use std::fmt::Debug;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_protocol::wire::Timestamp;
use tokio::sync::oneshot;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt as _};
use unimock::{MockFn as _, Unimock, matching};

use crate::clock::ClockMock;
use crate::jobs::Jobs;
use crate::logins::{
    LoginId, LoginStoreError, LoginStoreMock, ModelLogin, TokenLock, TokenLockMock, Tokens,
};

use super::provider::RefreshMock;
use super::rotation_tests::{login, tokens};
use super::{OAuth, SelectError};

#[tokio::test(start_paused = true)]
async fn a_failed_final_save_warns_once_and_releases_the_rotation_right() {
    let capture = Capture::default();
    let _subscriber =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(capture.clone()));
    let mut retry = Retry::new(LoginStoreError::Unavailable);
    retry.fail_first_save().await;
    capture.0.lock().unwrap().clear();

    let finished = tokio::time::timeout(Duration::from_secs(10), retry.jobs.finish()).await;
    assert!(
        matches!(finished, Ok(())),
        "finish never drained the final attempt"
    );
    assert_eq!(retry.attempts.load(Ordering::Relaxed), 2);
    assert_eq!(retry.released.try_recv(), Ok(()));

    let warnings = capture.0.lock().unwrap();
    assert_eq!(
        warnings.as_slice(),
        [(
            Level::WARN,
            Fields(vec![(
                "message".to_owned(),
                "Could not save rotated OAuth credentials before shutdown".to_owned(),
            )])
        )]
    );
}

#[tokio::test(start_paused = true)]
async fn a_superseded_save_ends_retry_and_releases_the_rotation_right() {
    let mut retry = Retry::new(LoginStoreError::Superseded);
    retry.fail_first_save().await;

    let released = tokio::time::timeout(Duration::from_secs(10), &mut retry.released).await;
    assert!(
        matches!(released, Ok(Ok(()))),
        "the superseded save still holds the right"
    );
    assert_eq!(retry.attempts.load(Ordering::Relaxed), 2);
    assert!(retry.jobs.tracker.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_removed_login_releases_the_rotation_right_without_another_save() {
    let mut retry = Retry::new(LoginStoreError::Superseded);
    retry.fail_first_save().await;
    *retry.record.lock().unwrap() = None;

    let released = tokio::time::timeout(Duration::from_secs(10), &mut retry.released).await;
    assert!(
        matches!(released, Ok(Ok(()))),
        "the removed login still holds the right"
    );
    assert_eq!(retry.attempts.load(Ordering::Relaxed), 1);
    assert!(retry.jobs.tracker.is_empty());
}

struct Retry {
    oauth: Arc<OAuth>,
    jobs: Jobs,
    attempts: Arc<AtomicUsize>,
    record: Arc<Mutex<Option<ModelLogin>>>,
    released: oneshot::Receiver<()>,
}

impl Retry {
    fn new(second_save: LoginStoreError) -> Self {
        let observed = login("retry-previous-access", "retry-previous-refresh", 0);
        let record = Arc::new(Mutex::new(Some(observed)));
        let attempts = Arc::new(AtomicUsize::new(0));
        let (release, released) = oneshot::channel();
        let lock: Box<dyn TokenLock> = Box::new(WatchedLock {
            release: Some(release),
            mock: Unimock::new(
                TokenLockMock::save
                    .each_call(matching!((expected, tokens)
                        if expected.refresh_token.expose() == "retry-previous-refresh"
                            && tokens.refresh_token.expose() == "retry-rotated-refresh"))
                    .answers_arc({
                        let attempts = attempts.clone();
                        Arc::new(move |_, _, _| {
                            Err(match attempts.fetch_add(1, Ordering::Relaxed) {
                                0 => LoginStoreError::Unavailable,
                                1 => second_save,
                                _ => LoginStoreError::Superseded,
                            })
                        })
                    }),
            ),
        });
        let store = Unimock::new((
            LoginStoreMock::model_login
                .each_call(matching!("retry-fixture-login"))
                .answers_arc({
                    let record = record.clone();
                    Arc::new(move |_, _| Ok(record.lock().unwrap().clone()))
                }),
            LoginStoreMock::lock_tokens
                .some_call(matching!((LoginId::Model(id)) if id == "retry-fixture-login"))
                .returns(Ok(lock))
                .once(),
        ));
        let provider = Unimock::new(
            RefreshMock::refresh
                .some_call(matching!(_, _))
                .returns(Ok(tokens(
                    "retry-fresh-access",
                    "retry-rotated-refresh",
                    3_600_000,
                )))
                .once(),
        );
        let clock = Unimock::new(
            ClockMock::now
                .each_call(matching!())
                .returns(Some(Timestamp::from_millis(1).unwrap())),
        );
        let jobs = Jobs::default();
        let oauth = Arc::new(OAuth::new(
            Arc::new(clock),
            Arc::new(provider),
            Arc::new(store),
            jobs.clone(),
        ));
        Self {
            oauth,
            jobs,
            attempts,
            record,
            released,
        }
    }

    async fn fail_first_save(&mut self) {
        let observed = self.record.lock().unwrap().clone().unwrap();
        assert!(matches!(
            self.oauth
                .model("retry-fixture-login", &observed, false)
                .await,
            Err(SelectError::Unavailable)
        ));
        assert_eq!(
            self.released.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        assert_eq!(self.attempts.load(Ordering::Relaxed), 1);
    }
}

struct WatchedLock {
    mock: Unimock,
    release: Option<oneshot::Sender<()>>,
}

#[async_trait::async_trait]
impl TokenLock for WatchedLock {
    async fn save(&mut self, expected: &Tokens, tokens: &Tokens) -> Result<(), LoginStoreError> {
        self.mock.save(expected, tokens).await
    }
}

impl Drop for WatchedLock {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(Level, Fields)>>>);

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0
            .lock()
            .unwrap()
            .push((*event.metadata().level(), fields));
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Fields(Vec<(String, String)>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        self.0.push((field.name().to_owned(), format!("{value:?}")));
    }
}
