// The display thread waits for the next presentation timestamp or window
// input. The decoder workers keep their normal scheduling priority.
use std::time::Duration;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_FAILED},
        System::Threading::{
            AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateWaitableTimerExW,
            SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_MODIFY_STATE,
        },
        UI::WindowsAndMessaging::{MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT},
    },
};

pub(super) struct PlaybackTimer {
    timer: Option<HANDLE>,
    task: Option<HANDLE>,
}
impl PlaybackTimer {
    pub(super) fn new(video: bool) -> Self {
        if !video {
            return Self {
                timer: None,
                task: None,
            };
        }
        const SYNCHRONIZE: u32 = 0x0010_0000;
        // SAFETY: unnamed, non-inheritable timer and a thread-local MMCSS
        // registration. Both are owned and released on this playback thread.
        unsafe {
            let timer = CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_MODIFY_STATE.0 | SYNCHRONIZE,
            )
            .ok();
            let task = AvSetMmThreadCharacteristicsW(w!("Playback"), &mut 0).ok();
            Self { timer, task }
        }
    }
    pub(super) fn wait(&self, remaining: f64) -> bool {
        let Some(timer) = self.timer else {
            return false;
        };
        // Leave a small allowance for pumping SDL events and the final present.
        // A relative wait in 100 ns units does not depend on wall-clock changes.
        if remaining <= 0.0 {
            return true;
        }
        let span = Duration::from_secs_f64(remaining.min(0.040));
        let due = -((span.as_nanos() / 100) as i64);
        // SAFETY: the valid timer handle remains live through the call. No APC
        // or periodic wakeups. A queued message also ends the wait.
        unsafe {
            if SetWaitableTimer(timer, &due, 0, None, None, false).is_err() {
                return false;
            }
            MsgWaitForMultipleObjectsEx(
                Some(&[timer]),
                span.as_millis() as u32 + 2,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) != WAIT_FAILED
        }
    }
}
impl Drop for PlaybackTimer {
    fn drop(&mut self) {
        // SAFETY: no other thread owns either handle.
        unsafe {
            if let Some(t) = self.timer.take() {
                let _ = CloseHandle(t);
            }
            if let Some(t) = self.task.take() {
                let _ = AvRevertMmThreadCharacteristics(t);
            }
        }
    }
}
