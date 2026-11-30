//! Dispatch buffer for the RESUME window (`GatewaySocket.enqueueDeferredEmit`).
//!
//! Events the server replays between RESUME and RESUMED are held back and
//! delivered in order once RESUMED arrives, so a resume that fails half way
//! never leaves the app with a partial replay. The buffer is bounded like the
//! official one (1024 entries / 16 MB); past the bound the replay is dropped
//! and the caller falls back to a fresh IDENTIFY session.

use crate::Dispatch;

pub(crate) const MAX_DEFERRED_DISPATCHES: usize = 1024;
pub(crate) const MAX_DEFERRED_DISPATCH_BYTES: usize = 16 * 1024 * 1024;

/// The buffer reached its entry or byte bound.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DeferredOverflow;

#[derive(Debug)]
pub(crate) struct DeferredDispatches {
    items: Vec<Dispatch>,
    bytes: usize,
    max_items: usize,
    max_bytes: usize,
    /// Sequence number the RESUME was sent with; restored if the replay is lost.
    base_seq: Option<u64>,
}

impl Default for DeferredDispatches {
    fn default() -> Self {
        Self::with_limits(MAX_DEFERRED_DISPATCHES, MAX_DEFERRED_DISPATCH_BYTES)
    }
}

impl DeferredDispatches {
    pub(crate) fn with_limits(max_items: usize, max_bytes: usize) -> Self {
        Self {
            items: Vec::new(),
            bytes: 0,
            max_items,
            max_bytes,
            base_seq: None,
        }
    }

    /// Starts a replay window for a RESUME sent at `seq`.
    pub(crate) fn begin(&mut self, seq: Option<u64>) {
        self.clear();
        self.base_seq = seq;
    }

    pub(crate) fn push(&mut self, dispatch: Dispatch) -> Result<(), DeferredOverflow> {
        let size = dispatch.d.to_string().len();
        if self.items.len() >= self.max_items || self.bytes.saturating_add(size) > self.max_bytes {
            self.clear();
            return Err(DeferredOverflow);
        }
        self.bytes += size;
        self.items.push(dispatch);
        Ok(())
    }

    /// Buffered dispatches in arrival order; empties the buffer.
    pub(crate) fn take(&mut self) -> Vec<Dispatch> {
        self.bytes = 0;
        self.base_seq = None;
        std::mem::take(&mut self.items)
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
        self.bytes = 0;
        self.base_seq = None;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// RESUME sequence to roll back to when buffered events were never delivered.
    pub(crate) fn base_seq(&self) -> Option<u64> {
        self.base_seq
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn dispatch(s: u64, d: serde_json::Value) -> Dispatch {
        Dispatch { t: "MESSAGE_CREATE".into(), s, d }
    }

    #[test]
    fn keeps_arrival_order_and_empties_on_take() {
        let mut buf = DeferredDispatches::default();
        buf.begin(Some(7));
        for s in 8..12 {
            buf.push(dispatch(s, json!({ "n": s }))).unwrap();
        }
        assert!(!buf.is_empty());
        assert_eq!(buf.base_seq(), Some(7));
        let seqs: Vec<u64> = buf.take().into_iter().map(|d| d.s).collect();
        assert_eq!(seqs, [8, 9, 10, 11]);
        assert!(buf.is_empty());
        assert_eq!(buf.base_seq(), None);
    }

    #[test]
    fn entry_bound_drops_the_replay() {
        let mut buf = DeferredDispatches::with_limits(3, usize::MAX);
        for s in 0..3 {
            assert!(buf.push(dispatch(s, json!(null))).is_ok());
        }
        assert_eq!(buf.push(dispatch(3, json!(null))), Err(DeferredOverflow));
        assert!(buf.is_empty(), "an overflow discards everything buffered");
    }

    #[test]
    fn byte_bound_drops_the_replay() {
        let mut buf = DeferredDispatches::with_limits(1024, 100);
        let big = json!({ "text": "x".repeat(60) });
        assert!(buf.push(dispatch(1, big.clone())).is_ok());
        assert_eq!(buf.push(dispatch(2, big)), Err(DeferredOverflow));
        assert!(buf.is_empty());
    }

    #[test]
    fn default_bounds_match_the_official_client() {
        assert_eq!(MAX_DEFERRED_DISPATCHES, 1024);
        assert_eq!(MAX_DEFERRED_DISPATCH_BYTES, 16 * 1024 * 1024);
    }
}
