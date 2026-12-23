//! Output-sink workers supervised by the mixer thread.
//!
//! The mixer owns whichever sink matches `AudioRoute`: [`CableSink`] runs the
//! WASAPI render thread (the original cable path, unchanged in behaviour), while
//! [`super::plugin_sink::PluginSink`] runs the pure 48 kHz pump into the OBS
//! plugin link. Sink threads are stopped and joined before a route switch starts
//! the next one, so two sinks never consume the mixer ring at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Sender;

use super::ring::Ring;
use super::wasapi::{self, RenderMsg};

/// A WASAPI render thread for one endpoint. `generation` identifies the sink
/// instance so late render messages from an already replaced thread are ignored.
pub(crate) struct CableSink {
    pub(crate) generation: u64,
    pub(crate) id: Option<String>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl CableSink {
    pub(crate) fn spawn(
        id: Option<String>,
        ring: Arc<Ring>,
        events: Sender<RenderMsg>,
        generation: u64,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let join = wasapi::spawn_render(id.clone(), ring, events, Arc::clone(&stop), generation)?;
        Ok(Self {
            generation,
            id,
            stop,
            join: Some(join),
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.join.as_ref().is_some_and(|join| !join.is_finished())
    }

    /// Asks the render thread to stop and reaps it. The render loop notices the
    /// flag within one device wait slice.
    pub(crate) fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Raises the process timer resolution to 1 ms for the lifetime of a guard, so
/// the 5 ms mixer pacing and render-thread waits stay accurate.
pub(crate) struct TimerResolution;

impl TimerResolution {
    pub(crate) fn raise() -> Self {
        unsafe {
            let _ = windows::Win32::Media::timeBeginPeriod(1);
        }
        Self
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Media::timeEndPeriod(1);
        }
    }
}
