//! Provide host services for the Rust BCL implementations.
use hao_vm::EnvProvider;
use std::cell::Cell;
pub(super) struct Environment {
    pub utc: i64,
    pub offset: i64,
    pub failed: Cell<bool>,
}
impl EnvProvider for Environment {
    fn processor_count(&self) -> i32 {
        std::thread::available_parallelism().map_or(1, |n| n.get().min(i32::MAX as usize) as i32)
    }
    fn new_line(&self) -> String {
        if cfg!(windows) { "\r\n" } else { "\n" }.into()
    }
    fn utc_now_ticks(&self) -> i64 {
        self.utc
    }
    fn local_utc_offset_ticks(&self) -> i64 {
        self.offset
    }
    fn new_guid(&self, _: u64) -> [u8; 16] {
        let mut bytes = [0; 16];
        if getrandom::fill(&mut bytes).is_err() {
            self.failed.set(true)
        }
        bytes[7] = (bytes[7] & 15) | 0x40;
        bytes[8] = (bytes[8] & 63) | 0x80;
        bytes
    }
}
