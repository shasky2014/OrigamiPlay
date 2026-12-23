// 仅 Windows 生效：把 icon.ico 嵌入 exe 资源，窗口标题栏 / 任务栏 / 资源管理器都会用它。
//
// icon.ico 放在本 crate 根目录（与 Cargo.toml 同级），由外部工具从 ico.svg 转换得到，
// 不在构建流程里做转换（避免引入 python / resvg 等额外依赖）。
// 非 Windows 平台由 winit / 打包脚本处理，这里直接跳过。
fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.compile().expect("嵌入应用图标失败");
    }
}