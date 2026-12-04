use std::collections::VecDeque;

pub struct LogBuffer {
    lines: VecDeque<Vec<u8>>,
    capacity: usize,
    follow: bool,
    scroll_offset: usize,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> LogBuffer {
        LogBuffer {
            lines: VecDeque::new(),
            capacity,
            follow: true,
            scroll_offset: 0,
        }
    }

    pub fn push(&mut self, line: Vec<u8>) {
        for segment in line.split(|byte| *byte == b'\r' || *byte == b'\n') {
            if segment.is_empty() {
                continue;
            }
            self.lines.push_back(segment.to_vec());
            while self.lines.len() > self.capacity {
                self.lines.pop_front();
            }
        }
        if self.follow {
            self.scroll_offset = 0;
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.scroll_offset = 0;
        self.follow = true;
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn follow(&self) -> bool {
        self.follow
    }

    pub fn set_follow(&mut self, on: bool) {
        self.follow = on;
        if on {
            self.scroll_offset = 0;
        }
    }

    pub fn scroll_up(&mut self, n: usize) {
        self.follow = false;
        let max = self.lines.len().saturating_sub(1);
        self.scroll_offset = (self.scroll_offset + n).min(max);
    }

    pub fn scroll_down(&mut self, n: usize) {
        self.scroll_offset = self.scroll_offset.saturating_sub(n);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll_offset = 0;
        self.follow = true;
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    pub fn visible(&self, height: usize) -> Vec<&[u8]> {
        if height == 0 {
            return Vec::new();
        }
        let start = self
            .lines
            .len()
            .saturating_sub(height.saturating_add(self.scroll_offset));
        self.lines
            .iter()
            .skip(start)
            .take(height)
            .map(Vec::as_slice)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_oldest_at_capacity() {
        let mut log = LogBuffer::new(3);
        for line in ["a", "b", "c", "d"] {
            log.push(line.as_bytes().to_vec());
        }
        assert_eq!(log.len(), 3);
        assert_eq!(log.visible(10), vec![b"b".as_slice(), b"c".as_slice(), b"d".as_slice()]);
    }

    #[test]
    fn visible_returns_last_height_lines() {
        let mut log = LogBuffer::new(100);
        for line in ["1", "2", "3", "4", "5"] {
            log.push(line.as_bytes().to_vec());
        }
        assert_eq!(log.visible(2), vec![b"4".as_slice(), b"5".as_slice()]);
    }

    #[test]
    fn scrolling_up_disables_follow_and_clamps() {
        let mut log = LogBuffer::new(100);
        for line in ["1", "2", "3"] {
            log.push(line.as_bytes().to_vec());
        }
        log.scroll_up(5);
        assert!(!log.follow());
        assert_eq!(log.scroll_offset(), 2);
        assert_eq!(log.visible(2), vec![b"1".as_slice(), b"2".as_slice()]);
        log.set_follow(true);
        assert_eq!(log.scroll_offset(), 0);
    }

    #[test]
    fn carriage_return_splits_into_separate_lines() {
        let mut log = LogBuffer::new(10);
        log.push(b"10%\r20%\r30%".to_vec());
        assert_eq!(log.len(), 3);
        assert_eq!(log.visible(3), vec![b"10%".as_slice(), b"20%".as_slice(), b"30%".as_slice()]);
    }

    #[test]
    fn empty_pushes_are_skipped() {
        let mut log = LogBuffer::new(10);
        log.push(b"\n".to_vec());
        assert!(log.is_empty());
    }
}
