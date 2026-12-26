//! Shows pictures on their own thread, so a slow one cannot hold up the
//! machine.
//!
//! The window hands over each picture and carries on. If the last one is
//! still being shown, the new picture waits, replacing any already waiting:
//! only the newest matters. Making, resizing and closing the surface stay on
//! the window's thread, as macOS requires.

use crate::frame_stats::FrameStats;
use emu198x_native_video::{PresentationProfile, VideoPresenterError, WgpuVideoPresenter};
use emu198x_shell::CapturedFrame;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One picture and how to show it.
pub(crate) struct Picture {
    pub(crate) frame: CapturedFrame,
    pub(crate) profile: PresentationProfile,
    /// The machine's frame length, or `None` for a picture the machine did
    /// not draw, which is left out of the frame statistics.
    pub(crate) expected: Option<Duration>,
}

/// What the picture thread needs from a presenter.
trait Present: Send + 'static {
    fn show(&mut self, picture: &Picture) -> Result<bool, VideoPresenterError>;
}

impl Present for WgpuVideoPresenter {
    fn show(&mut self, picture: &Picture) -> Result<bool, VideoPresenterError> {
        self.present_with_status(&picture.frame, &picture.profile)
    }
}

#[derive(Default)]
struct Waiting {
    picture: Option<Picture>,
    error: Option<VideoPresenterError>,
    closed: bool,
}

struct Shared<P> {
    waiting: Mutex<Waiting>,
    changed: Condvar,
    presenter: Mutex<P>,
}

/// A presenter and the thread that drives it.
pub(crate) struct PictureThread<P = WgpuVideoPresenter> {
    shared: Arc<Shared<P>>,
    thread: Option<JoinHandle<()>>,
}

/// Take a lock even if a thread panicked while holding it: the panic has been
/// reported, and the window still has to close.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[allow(private_bounds)]
impl<P: Present> PictureThread<P> {
    /// Start showing pictures with `presenter`.
    pub(crate) fn new(presenter: P) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            waiting: Mutex::default(),
            changed: Condvar::new(),
            presenter: Mutex::new(presenter),
        });
        let thread = std::thread::Builder::new()
            .name("emu198x pictures".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                move || run(&shared)
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Show `picture` as soon as the last one is done.
    pub(crate) fn show(&self, picture: Picture) {
        lock(&self.shared.waiting).picture = Some(picture);
        self.shared.changed.notify_one();
    }

    /// The error that stopped the thread, if one has.
    pub(crate) fn take_error(&self) -> Option<VideoPresenterError> {
        lock(&self.shared.waiting).error.take()
    }

    /// Use the presenter on this thread, once any picture in hand is shown.
    pub(crate) fn with_presenter<T>(&self, act: impl FnOnce(&mut P) -> T) -> T {
        act(&mut lock(&self.shared.presenter))
    }

    /// Drop any picture still waiting, then use the presenter.
    pub(crate) fn discard_waiting<T>(&self, act: impl FnOnce(&mut P) -> T) -> T {
        let mut presenter = lock(&self.shared.presenter);
        lock(&self.shared.waiting).picture = None;
        act(&mut presenter)
    }
}

impl<P> Drop for PictureThread<P> {
    /// Wait for the thread, so the surface is closed on this one.
    fn drop(&mut self) {
        lock(&self.shared.waiting).closed = true;
        self.shared.changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run<P: Present>(shared: &Shared<P>) {
    let mut stats = std::env::var_os("EMU198X_FRAME_STATS").map(|_| FrameStats::default());
    loop {
        let waiting = shared
            .changed
            .wait_while(lock(&shared.waiting), |waiting| {
                waiting.picture.is_none() && !waiting.closed
            })
            .unwrap_or_else(PoisonError::into_inner);
        if waiting.closed {
            return;
        }
        drop(waiting);
        // The presenter comes first, so that `discard_waiting` cannot miss a
        // picture that is between the two locks.
        let mut presenter = lock(&shared.presenter);
        let Some(picture) = lock(&shared.waiting).picture.take() else {
            continue;
        };
        let started = Instant::now();
        let shown = presenter.show(&picture);
        drop(presenter);
        match shown {
            Ok(shown) => observe(stats.as_mut(), &picture, shown, started.elapsed()),
            Err(error) => {
                lock(&shared.waiting).error = Some(error);
                return;
            }
        }
    }
}

fn observe(stats: Option<&mut FrameStats>, picture: &Picture, shown: bool, submit: Duration) {
    let (Some(stats), Some(expected)) = (stats, picture.expected) else {
        return;
    };
    if shown {
        stats.observe(
            picture.frame.timestamp,
            picture.profile.clock_hz,
            picture.profile.filter,
            submit,
            expected,
        );
    } else {
        stats.suspend();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emu198x_shell::{MachineTime, PixelFormat};
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// Reports each picture's time, then waits to be let go.
    struct Gate {
        started: Sender<u64>,
        go: Receiver<Result<bool, VideoPresenterError>>,
        seen: Vec<u64>,
    }

    impl Present for Gate {
        fn show(&mut self, picture: &Picture) -> Result<bool, VideoPresenterError> {
            let time = picture.frame.timestamp.get();
            self.seen.push(time);
            self.started.send(time).expect("the test is listening");
            self.go.recv().expect("the test says when")
        }
    }

    type Started = Receiver<u64>;
    type Go = Sender<Result<bool, VideoPresenterError>>;

    fn gated() -> (PictureThread<Gate>, Started, Go) {
        let (started, started_rx) = channel();
        let (go_tx, go) = channel();
        let gate = Gate {
            started,
            go,
            seen: Vec::new(),
        };
        (
            PictureThread::new(gate).expect("thread starts"),
            started_rx,
            go_tx,
        )
    }

    fn picture(time: u64) -> Picture {
        Picture {
            frame: CapturedFrame {
                timestamp: MachineTime::new(time),
                signal: None,
                format: PixelFormat::Rgba8888,
                width: 1,
                height: 1,
                palette: None,
                pixels: vec![0; 4],
            },
            profile: PresentationProfile::raw(),
            expected: None,
        }
    }

    #[test]
    fn a_slow_picture_is_followed_by_the_newest_one() {
        let (thread, started, go) = gated();
        thread.show(picture(1));
        assert_eq!(started.recv(), Ok(1));
        // The first is still being shown, and none of these wait for it.
        for time in 2..=4 {
            thread.show(picture(time));
        }
        go.send(Ok(true)).expect("the thread is waiting");
        assert_eq!(started.recv(), Ok(4));
        go.send(Ok(true)).expect("the thread is waiting");
        assert_eq!(thread.with_presenter(|gate| gate.seen.clone()), [1, 4]);
    }

    #[test]
    fn a_discarded_picture_is_never_shown() {
        let (thread, started, go) = gated();
        thread.show(picture(1));
        assert_eq!(started.recv(), Ok(1));
        thread.show(picture(2));
        std::thread::scope(|scope| {
            let discard = scope.spawn(|| thread.discard_waiting(|gate| gate.seen.clone()));
            go.send(Ok(true)).expect("the thread is waiting");
            // Either picture 2 was already in hand, and finished first, or it
            // was dropped. It never appears after the discard.
            let _ = go.send(Ok(true));
            let before = discard.join().expect("discard finishes");
            thread.show(picture(3));
            let _ = go.send(Ok(true));
            while started.recv() != Ok(3) {}
            let after = thread.with_presenter(|gate| gate.seen.clone());
            assert_eq!(after[..before.len()], before);
            assert_eq!(after[before.len()..], [3]);
        });
    }

    #[test]
    fn an_error_reaches_the_window() {
        let (thread, started, go) = gated();
        thread.show(picture(1));
        assert_eq!(started.recv(), Ok(1));
        assert!(thread.take_error().is_none());
        go.send(Err(VideoPresenterError::SurfaceUnrecoverable))
            .expect("the thread is waiting");
        let deadline = Instant::now() + Duration::from_secs(10);
        while thread.take_error().is_none() {
            assert!(Instant::now() < deadline, "the error never arrived");
            std::thread::yield_now();
        }
        // Later pictures go nowhere, and closing does not hang.
        thread.show(picture(2));
    }
}
