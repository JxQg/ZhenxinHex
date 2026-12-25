//! 客户端单实例互斥与二次启动唤醒。
//!
//! 在 Windows 当前用户会话（`Local\` 命名空间）内通过命名互斥体确保只运行一个
//! `ZhenxinHex` 实例；检测到已有实例运行时，通过命名自动重置事件通知主实例
//! 恢复并置前已有窗口，新进程随即静默退出。

/// 默认命名互斥体名称（限定当前会话，无需管理员权限）。
pub const DEFAULT_MUTEX_NAME: &str = "Local\\ZhenxinHex.SingleInstance.Mutex";
/// 默认命名唤醒事件名称。
pub const DEFAULT_WAKE_EVENT_NAME: &str = "Local\\ZhenxinHex.SingleInstance.WakeEvent";

/// 单实例获取结果。
pub enum AcquireResult {
    /// 当前进程是唯一主实例，须在运行期间持有该守卫。
    Primary(SingleInstanceGuard),
    /// 已有主实例在运行，且已尝试向其发送唤醒信号。
    AlreadyRunning,
}

/// 单实例内核对象守卫，释放时自动关闭句柄。
#[cfg(windows)]
pub struct SingleInstanceGuard {
    mutex: isize,
    wake_event: isize,
}

#[cfg(windows)]
impl SingleInstanceGuard {
    fn empty() -> Self {
        Self {
            mutex: 0,
            wake_event: 0,
        }
    }

    /// 非阻塞检查是否收到二次启动唤醒信号（自动重置事件，触发后立即复位）。
    pub fn poll_wake_signal(&self) -> bool {
        if self.wake_event == 0 {
            return false;
        }
        use winapi::um::synchapi::WaitForSingleObject;
        use winapi::um::winbase::WAIT_OBJECT_0;
        use winapi::um::winnt::HANDLE;

        unsafe { WaitForSingleObject(self.wake_event as HANDLE, 0) == WAIT_OBJECT_0 }
    }
}

#[cfg(windows)]
// 仅保存只读 Win32 同步句柄值，通过线程安全内核 API 访问，并在唯一所有权析构时关闭。
unsafe impl Send for SingleInstanceGuard {}
#[cfg(windows)]
unsafe impl Sync for SingleInstanceGuard {}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        use winapi::um::handleapi::CloseHandle;
        use winapi::um::winnt::HANDLE;

        unsafe {
            if self.wake_event != 0 {
                CloseHandle(self.wake_event as HANDLE);
            }
            if self.mutex != 0 {
                CloseHandle(self.mutex as HANDLE);
            }
        }
    }
}

/// 非 Windows 平台占位守卫。
#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
impl SingleInstanceGuard {
    /// 非 Windows 平台暂无唤醒事件，始终返回 `false`。
    pub fn poll_wake_signal(&self) -> bool {
        false
    }
}

/// 使用默认名称获取客户端单实例锁。
pub fn acquire() -> AcquireResult {
    acquire_with_names(DEFAULT_MUTEX_NAME, DEFAULT_WAKE_EVENT_NAME)
}

/// 使用指定名称获取单实例锁（便于单元测试隔离，不干扰真实运行的客户端）。
#[cfg(windows)]
pub(crate) fn acquire_with_names(mutex_name: &str, event_name: &str) -> AcquireResult {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use winapi::shared::winerror::ERROR_ALREADY_EXISTS;
    use winapi::um::errhandlingapi::GetLastError;
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::synchapi::{CreateEventW, CreateMutexW};

    let wide_mutex: Vec<u16> = OsStr::new(mutex_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let wide_event: Vec<u16> = OsStr::new(event_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        for round in 0..2 {
            // bInitialOwner = 0，避免互斥体绑定创建线程并在异常退出时产生遗弃状态。
            let mutex = CreateMutexW(ptr::null_mut(), 0, wide_mutex.as_ptr());
            if mutex.is_null() {
                tracing::warn!(
                    "创建单实例互斥体失败（错误码 {}），已降级允许启动",
                    GetLastError()
                );
                return AcquireResult::Primary(SingleInstanceGuard::empty());
            }

            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                if signal_existing_instance(&wide_event) || round == 1 {
                    return AcquireResult::AlreadyRunning;
                }
                // 旧实例可能在打开唤醒事件期间刚退出，重新竞选一次主实例
                continue;
            }

            let wake_event = CreateEventW(ptr::null_mut(), 0, 0, wide_event.as_ptr());
            if wake_event.is_null() {
                tracing::warn!(
                    "创建单实例唤醒事件失败（错误码 {}），重复启动将无法自动置前窗口",
                    GetLastError()
                );
            }

            return AcquireResult::Primary(SingleInstanceGuard {
                mutex: mutex as isize,
                wake_event: wake_event as isize,
            });
        }
        AcquireResult::AlreadyRunning
    }
}

#[cfg(windows)]
fn signal_existing_instance(wide_event: &[u16]) -> bool {
    use std::thread;
    use std::time::Duration;
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::synchapi::{OpenEventW, SetEvent};
    use winapi::um::winnt::EVENT_MODIFY_STATE;
    use winapi::um::winuser::{AllowSetForegroundWindow, ASFW_ANY};

    unsafe {
        // 授权已有主实例在被唤醒时调用 SetForegroundWindow 将窗口置前。
        AllowSetForegroundWindow(ASFW_ANY);

        for attempt in 0..10 {
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, wide_event.as_ptr());
            if !ev.is_null() {
                SetEvent(ev);
                CloseHandle(ev);
                return true;
            }
            if attempt + 1 < 10 {
                thread::sleep(Duration::from_millis(50));
            }
        }
        false
    }
}

/// 非 Windows 平台暂不做互斥限制，直接作为主实例继续启动。
#[cfg(not(windows))]
pub(crate) fn acquire_with_names(_mutex_name: &str, _event_name: &str) -> AcquireResult {
    AcquireResult::Primary(SingleInstanceGuard)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn single_instance_blocks_second_and_signals_wake_event() {
        let pid = std::process::id();
        let mutex_name = format!("Local\\ZhenxinHex.Test.{pid}.Mutex");
        let event_name = format!("Local\\ZhenxinHex.Test.{pid}.WakeEvent");

        let guard1 = match acquire_with_names(&mutex_name, &event_name) {
            AcquireResult::Primary(g) => g,
            AcquireResult::AlreadyRunning => panic!("首次获取单实例锁应成功"),
        };
        assert!(!guard1.poll_wake_signal(), "初始状态不应存在唤醒信号");

        assert!(
            matches!(
                acquire_with_names(&mutex_name, &event_name),
                AcquireResult::AlreadyRunning
            ),
            "重复获取应返回 AlreadyRunning"
        );
        assert!(guard1.poll_wake_signal(), "重复启动应触发唤醒信号");
        assert!(
            !guard1.poll_wake_signal(),
            "自动重置事件消费后应回到无信号状态"
        );

        drop(guard1);

        let guard2 = match acquire_with_names(&mutex_name, &event_name) {
            AcquireResult::Primary(g) => g,
            AcquireResult::AlreadyRunning => panic!("主实例释放后应允许重新获取"),
        };
        drop(guard2);
    }
}
