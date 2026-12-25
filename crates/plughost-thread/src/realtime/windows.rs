use std::time::Duration;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

use crate::RealtimeError;

pub(super) struct Schedule {
    task: HANDLE,
}

impl Schedule {
    pub(super) fn enter(_period: Duration) -> Result<Schedule, RealtimeError> {
        let name: Vec<u16> = "Pro Audio".encode_utf16().chain([0]).collect();
        let mut index = 0;
        // SAFETY: a NUL-terminated task name and a valid index.
        let task = unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index) };
        if task.is_null() {
            return Err(RealtimeError::Refused);
        }
        Ok(Schedule { task })
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        // SAFETY: the task handle this thread joined.
        unsafe { AvRevertMmThreadCharacteristics(self.task) };
    }
}
