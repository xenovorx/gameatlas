//! The state hub: the latest telemetry frame and waypoints, shared by collectors and the server.
//!
//! `tokio::sync::watch` keeps only the newest value, so a slow browser never builds a backlog:
//! it just skips to the latest frame.

use gameatlas_protocol::{TelemetryFrame, WaypointState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::watch;

#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

struct Inner {
    frame: watch::Sender<Option<TelemetryFrame>>,
    waypoints: watch::Sender<WaypointState>,
    /// When the latest frame was published, on this PC's clock (ms; 0 = never).
    published_ms: AtomicU64,
}

impl Hub {
    pub fn new(waypoints: WaypointState) -> Self {
        let (frame, _) = watch::channel(None);
        let (waypoints, _) = watch::channel(waypoints);
        Self { inner: Arc::new(Inner { frame, waypoints, published_ms: AtomicU64::new(0) }) }
    }

    /// Publish a new frame to every subscriber.
    pub fn publish(&self, frame: TelemetryFrame) {
        self.inner.published_ms.store(crate::now_ms(), Ordering::Relaxed);
        self.inner.frame.send_replace(Some(frame));
    }

    /// When the latest frame was published, on this PC's clock (ms), or 0 if none was.
    pub fn published_ms(&self) -> u64 {
        self.inner.published_ms.load(Ordering::Relaxed)
    }

    pub fn latest(&self) -> Option<TelemetryFrame> {
        self.inner.frame.borrow().clone()
    }

    pub fn subscribe_frames(&self) -> watch::Receiver<Option<TelemetryFrame>> {
        self.inner.frame.subscribe()
    }

    pub fn waypoints(&self) -> WaypointState {
        self.inner.waypoints.borrow().clone()
    }

    pub fn set_waypoints(&self, w: WaypointState) {
        self.inner.waypoints.send_replace(w);
    }

    pub fn subscribe_waypoints(&self) -> watch::Receiver<WaypointState> {
        self.inner.waypoints.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscribers_see_latest_frame() {
        let hub = Hub::new(WaypointState::default());
        let mut rx = hub.subscribe_frames();
        let mut f: TelemetryFrame = serde_json::from_str(r#"{"game_id":"demo","ts_ms":1}"#).unwrap();
        hub.publish(f.clone());
        f.ts_ms = 2;
        hub.publish(f);
        rx.changed().await.unwrap();
        assert_eq!(rx.borrow_and_update().as_ref().unwrap().ts_ms, 2);
        assert_eq!(hub.latest().unwrap().ts_ms, 2);
        assert!(hub.published_ms() > 0);
    }
}
