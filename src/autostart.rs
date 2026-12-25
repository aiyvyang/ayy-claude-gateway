use std::path::Path;

use anyhow::{Context, Result};
use auto_launch::{
    AutoLaunch, AutoLaunchBuilder, LinuxLaunchMode, MacOSLaunchMode, WindowsEnableMode,
};

pub fn manager(executable: &Path, config_path: &Path) -> Result<AutoLaunch> {
    let executable = executable.to_string_lossy().into_owned();
    let config = config_path.to_string_lossy().into_owned();
    let mut builder = AutoLaunchBuilder::new();
    builder
        .set_app_name("ayy-claude-gateway")
        .set_app_path(&executable)
        .set_args(&["--tray", "--config", &config])
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
        .set_macos_launch_mode(MacOSLaunchMode::LaunchAgent)
        .set_linux_launch_mode(LinuxLaunchMode::XdgAutostart);
    builder.build().context("创建开机自启管理器失败")
}

pub fn set_enabled(executable: &Path, config_path: &Path, enabled: bool) -> Result<()> {
    let launcher = manager(executable, config_path)?;
    if enabled {
        launcher.enable().context("启用开机自启失败")
    } else {
        launcher.disable().context("关闭开机自启失败")
    }
}
