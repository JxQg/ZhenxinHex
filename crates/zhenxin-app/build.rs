//! ZhenxinHex Windows 可执行文件资源构建脚本（嵌入应用图标与版本元信息）。

fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed=assets/app.ico");
        if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/app.ico")
                .set("ProductName", "ZhenxinHex")
                .set(
                    "FileDescription",
                    "ZhenxinHex - 英雄联盟自定义对局评分与均衡分组工具",
                )
                .set("InternalName", "ZhenxinHex")
                .set("OriginalFilename", "ZhenxinHex.exe");
            res.compile()
                .expect("编译 Windows 资源（图标与版本信息）失败");
        }
    }
}
