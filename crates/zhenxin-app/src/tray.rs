//! Windows 系统托盘图标与右键菜单管理（基于 `tray-icon 0.29`）。
//!
//! 内嵌 `assets/tray-icon.png` 并通过 `image` 解码为 RGBA，确保单文件便携分发不依赖外部图标。
//! 右键菜单提供：显示主窗口、立即同步本人战绩、退出 ZhenxinHex。

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/tray-icon.png");

/// 托盘菜单触发的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    SyncNow,
    Quit,
}

/// 托盘句柄封装；必须存活在创建它的主事件循环线程上。
pub struct AppTray {
    icon: TrayIcon,
    id_show: MenuId,
    id_sync: MenuId,
    id_quit: MenuId,
}

impl AppTray {
    /// 创建系统托盘图标并挂载菜单。
    pub fn create(initial_tooltip: &str) -> Result<Self, String> {
        let icon = decode_tray_icon()?;
        let menu = Menu::new();

        let item_show = MenuItem::new("显示主窗口", true, None);
        let item_sync = MenuItem::new("立即同步本人战绩", true, None);
        let item_quit = MenuItem::new("退出 ZhenxinHex", true, None);

        let id_show = item_show.id().clone();
        let id_sync = item_sync.id().clone();
        let id_quit = item_quit.id().clone();

        menu.append(&item_show)
            .map_err(|e| format!("追加托盘菜单项失败: {e}"))?;
        menu.append(&item_sync)
            .map_err(|e| format!("追加托盘菜单项失败: {e}"))?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| format!("追加托盘分隔符失败: {e}"))?;
        menu.append(&item_quit)
            .map_err(|e| format!("追加托盘菜单项失败: {e}"))?;

        let tray = TrayIconBuilder::new()
            .with_id("zhenxinhex-tray")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(initial_tooltip)
            .with_icon(icon)
            .build()
            .map_err(|e| format!("创建系统托盘图标失败: {e}"))?;

        Ok(Self {
            icon: tray,
            id_show,
            id_sync,
            id_quit,
        })
    }

    /// 动态更新托盘悬浮提示文案。
    pub fn set_tooltip(&self, tooltip: &str) {
        if let Err(err) = self.icon.set_tooltip(Some(tooltip)) {
            tracing::debug!("更新托盘提示失败: {err}");
        }
    }

    /// 非阻塞轮询托盘图标点击与菜单事件。
    pub fn poll_events(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_show {
                actions.push(TrayAction::ShowWindow);
            } else if ev.id == self.id_sync {
                actions.push(TrayAction::SyncNow);
            } else if ev.id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                actions.push(TrayAction::ShowWindow);
            }
        }

        actions
    }
}

fn decode_tray_icon() -> Result<Icon, String> {
    let img = image::load_from_memory_with_format(TRAY_ICON_PNG, image::ImageFormat::Png)
        .map_err(|e| format!("解码内嵌托盘图标失败: {e}"))?
        .into_rgba8();
    let (width, height) = img.dimensions();
    Icon::from_rgba(img.into_raw(), width, height)
        .map_err(|e| format!("构建托盘 Icon 对象失败: {e}"))
}

/// 隐藏主窗口并从 Windows 任务栏移除图标，仅保留系统托盘。
pub fn hide_window_to_tray(window: &gpui::Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use winapi::shared::windef::HWND;
        use winapi::um::winuser::{ShowWindow, SW_HIDE};

        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let hwnd = win32.hwnd.get() as HWND;
                unsafe {
                    ShowWindow(hwnd, SW_HIDE);
                }
                return;
            }
        }
    }
    window.minimize_window();
}

/// 从系统托盘恢复显示主窗口并置于前台。
pub fn restore_window_from_tray(window: &mut gpui::Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use winapi::shared::windef::HWND;
        use winapi::um::winuser::{
            BringWindowToTop, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };

        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                let hwnd = win32.hwnd.get() as HWND;
                unsafe {
                    ShowWindow(hwnd, SW_SHOW);
                    if IsIconic(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    }
                    BringWindowToTop(hwnd);
                    SetForegroundWindow(hwnd);
                }
            }
        }
    }
    window.activate_window();
    window.refresh();
}
