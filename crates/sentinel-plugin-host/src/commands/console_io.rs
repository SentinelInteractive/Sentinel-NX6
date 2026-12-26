//! Copied, bounded messages between managed callers and the menu input thread.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{MAX_CONSOLE_HISTORY_BYTES, MAX_CONSOLE_HISTORY_ENTRIES, MAX_CONSOLE_OUTPUT_BYTES};

static OPEN: AtomicBool = AtomicBool::new(false);
static QUEUE: Mutex<ConsoleQueue> = Mutex::new(ConsoleQueue::new());

#[derive(Debug, PartialEq, Eq)]
pub enum ConsoleRequest {
    Print(String),
    Open(bool),
}

struct ConsoleQueue {
    requests: VecDeque<ConsoleRequest>,
    bytes: usize,
}

impl ConsoleQueue {
    const fn new() -> Self {
        Self {
            requests: VecDeque::new(),
            bytes: 0,
        }
    }

    fn push(&mut self, request: ConsoleRequest) {
        if matches!(request, ConsoleRequest::Open(_)) {
            self.requests
                .retain(|entry| !matches!(entry, ConsoleRequest::Open(_)));
        }
        let cost = request_bytes(&request);
        while self.requests.len() >= MAX_CONSOLE_HISTORY_ENTRIES
            || self.bytes.saturating_add(cost) > MAX_CONSOLE_HISTORY_BYTES
        {
            let Some(index) = self
                .requests
                .iter()
                .position(|entry| matches!(entry, ConsoleRequest::Print(_)))
            else {
                break;
            };
            let old = self.requests.remove(index).expect("located print");
            self.bytes -= request_bytes(&old);
        }
        self.bytes += cost;
        self.requests.push_back(request);
    }
}

fn request_bytes(request: &ConsoleRequest) -> usize {
    match request {
        ConsoleRequest::Print(text) => text.len(),
        ConsoleRequest::Open(_) => 0,
    }
}

/// The UI owns publication. Callers never mutate menu/capture state directly.
pub fn publish_open(open: bool) {
    OPEN.store(open, Ordering::Release);
}

pub fn is_open() -> bool {
    OPEN.load(Ordering::Acquire)
}

/// Keep the newest output if producers outrun the UI; both queue bounds match
/// the retained console history bounds. Truncation preserves UTF-8 boundaries.
pub fn print(text: &str) {
    let mut end = text.len().min(MAX_CONSOLE_OUTPUT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(ConsoleRequest::Print(text[..end].to_owned()));
}

pub fn request_open(open: bool) -> bool {
    QUEUE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(ConsoleRequest::Open(open));
    true
}

pub fn drain() -> Vec<ConsoleRequest> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    queue.bytes = 0;
    queue.requests.drain(..).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_evicts_oldest_with_both_bounds_and_keeps_request_order() {
        let mut queue = ConsoleQueue::new();
        for _ in 0..MAX_CONSOLE_HISTORY_ENTRIES * 2 {
            queue.push(ConsoleRequest::Print("x".repeat(MAX_CONSOLE_OUTPUT_BYTES)));
            assert!(queue.requests.len() <= MAX_CONSOLE_HISTORY_ENTRIES);
            assert!(queue.bytes <= MAX_CONSOLE_HISTORY_BYTES);
        }
        queue.push(ConsoleRequest::Open(true));
        queue.push(ConsoleRequest::Open(false));
        assert_eq!(queue.requests.pop_back(), Some(ConsoleRequest::Open(false)));
        assert!(
            !queue
                .requests
                .iter()
                .any(|entry| matches!(entry, ConsoleRequest::Open(_)))
        );
        queue.push(ConsoleRequest::Open(false));
        for _ in 0..MAX_CONSOLE_HISTORY_ENTRIES * 2 {
            queue.push(ConsoleRequest::Print("x".repeat(MAX_CONSOLE_OUTPUT_BYTES)));
        }
        assert!(queue.requests.contains(&ConsoleRequest::Open(false)));
    }
}
