//! origami-app：Rust 原生桌面应用（契约 03 §3.4）。
//!
//! 依赖规则（04 §5.2）：依赖三个库 + winit / egui + tracing；
//! 只做编排，不承载解算或渲染实现；日志由本 crate 统一落盘。
//!
//! 本文件只负责把各环节组装起来：窗口 / 事件循环 / wgpu / egui 接入 / 渲染循环；
//! 各可视化组件逻辑在 `origami-render`（3D 舞台 `Stage`、2D 悬浮窗 `SvgOverlay`、
//! 通用悬浮框 `overlay_window` 等），系统原生菜单在 `menu` 模块，应用层 UI 编排在 `ui` 模块。
//!
//! M0-T3：winit 窗口 + wgpu 初始化 + 空舞台清屏（深色背景，02 §7.2 默认黑主题）。
//! M0-T4：接入 origami-render 3D 舞台（透视相机 + 网格地面）。
//! M0-T5：系统原生菜单（File / View / Help，muda），事件经 proxy 进入事件循环。
//! M0-T6：2D 悬浮窗（占位图，M1 接 resvg 光栅化 SVG）。

// Windows：Release 构建按 GUI 子系统链接，双击 exe 不再弹出命令行窗口；
// Debug 保留控制台便于开发时看 eprintln / panic 输出（日志另有 logs/ 落盘）。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod layout;
mod log;
mod menu;
mod ui;

use winit::{
    event::{ElementState, Event, KeyEvent, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{KeyCode, PhysicalKey},
    window::WindowAttributes,
};

/// 自定义事件：egui 重绘唤醒 + 文件对话框选中结果 + 原生菜单动作。
#[derive(Debug)]
pub(crate) enum AppEvent {
    RequestRepaint,
    /// 后台线程选中 SVG 后发回主线程加载（避免阻塞事件循环）。
    OpenSvg(std::path::PathBuf),
    /// 系统原生菜单项被激活（id 由 `menu::AppMenu::action_for` 映射为动作）。
    Menu(muda::MenuId),
    /// 后台线程选中导出路径后发回主线程执行导出（设备 / 队列只在主线程使用）。
    ExportFrame(origami_render::ExportFormat, std::path::PathBuf),
}

/// 极简 block_on：wgpu 的 request_device / enumerate_adapters 返回 Future，
/// 原项目不引入 pollster / futures 依赖，用标准库 Waker 挂起线程即可。
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        task::{Context, Poll, Wake, Waker},
    };

    struct ThreadWaker {
        thread: std::thread::Thread,
        signaled: AtomicBool,
    }
    impl Wake for ThreadWaker {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.signaled.store(true, Ordering::SeqCst);
            self.thread.unpark();
        }
    }

    let state = Arc::new(ThreadWaker {
        thread: std::thread::current(),
        signaled: AtomicBool::new(false),
    });
    let waker = Waker::from(Arc::clone(&state));
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => {
                // 先清标志再 park，避免 wake 发生在 park 之前导致丢唤醒。
                if !state.signaled.swap(false, Ordering::SeqCst) {
                    std::thread::park();
                }
            }
        }
    }
}

/// 应用窗口图标：编译期嵌入的 icon.ico 解码为 RGBA，交给 winit。
/// exe 资源图标（资源管理器 / 任务栏）由 build.rs 负责；窗口左上角图标
/// winit 不会自动读 exe 资源，必须显式 with_icon，否则显示系统默认图标。
fn app_icon() -> Option<winit::window::Icon> {
    const ICO: &[u8] = include_bytes!("../icon.ico");
    let img = image::load_from_memory(ICO).ok()?;
    let rgba = img.to_rgba();
    let (w, h) = rgba.dimensions();
    winit::window::Icon::from_rgba(rgba.into_raw(), w, h).ok()
}

/// macOS：运行时设置 Dock 图标。
///
/// mac 没有"把图标编进二进制"的资源机制（那是 Windows rc 资源），裸二进制的
/// Dock / Finder 图标只能调 NSApplication API 注入；若以后打包成 .app bundle，
/// 应由 Info.plist + Contents/Resources/*.icns 接管，这段代码可删。
/// 用 objc2 动态 msg_send，不引 cocoa 全家桶；依赖 winit 已链接的 AppKit。
#[cfg(target_os = "macos")]
fn set_macos_dock_icon() {
    use objc2::{class, msg_send, runtime::AnyObject};

    // NSImage 只认 PNG 等图像格式，不吃裸 RGBA：把嵌入的 ico 解码后重编码为 PNG 字节。
    let png = {
        const ICO: &[u8] = include_bytes!("../icon.ico");
        match image::load_from_memory(ICO) {
            Ok(img) => {
                let mut buf = std::io::Cursor::new(Vec::new());
                match img.write_to(&mut buf, image::ImageFormat::Png) {
                    Ok(_) => buf.into_inner(),
                    Err(e) => {
                        eprintln!("应用图标转 PNG 失败: {e}");
                        return;
                    }
                }
            }
            Err(e) => {
                eprintln!("应用图标解码失败: {e}");
                return;
            }
        }
    };

    // NSData → NSImage → NSApplication.setApplicationIconImage:
    // 三个对象启动时创建一次即弃，不做手动 release（量可忽略，避免 MRC 所有权纠结）。
    unsafe {
        let data: *mut AnyObject =
            msg_send![class!(NSData), dataWithBytes:png.as_ptr() length:png.len()];
        let alloced: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![alloced, initWithData:data];
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setApplicationIconImage:image];
    }
}

#[allow(deprecated)]
fn main() {
    // macOS：菜单用 muda 安装为系统全局菜单栏（屏幕顶部），需关闭 winit 默认菜单并确保
    // 应用以 Regular 激活策略运行（否则没有 Dock 图标 / 菜单栏）。
    #[cfg(target_os = "macos")]
    let event_loop = {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        let mut builder = EventLoop::<AppEvent>::with_user_event();
        builder
            .with_default_menu(false)
            .with_activation_policy(ActivationPolicy::Regular);
        builder.build().expect("创建事件循环失败")
    };
    #[cfg(not(target_os = "macos"))]
    let event_loop = EventLoop::<AppEvent>::with_user_event().build().expect("创建事件循环失败");
    let proxy: EventLoopProxy<AppEvent> = event_loop.create_proxy();
    let window = std::sync::Arc::new(
        event_loop
            .create_window(
                WindowAttributes::default()
                    .with_title("OrigamiPlay")
                    .with_window_icon(app_icon())
                    .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0))
                    // 先隐藏创建：等菜单栏 / wgpu / egui / 布局全部初始化完再显示，
                    // 否则窗口会以未绘制的黑色背景先出现在屏幕上（启动瞬间底部黑条）。
                    .with_visible(false),
            )
            .expect("创建窗口失败"),
    );

    // macOS：winit 已创建 NSApplication，此时注入 Dock 图标。
    #[cfg(target_os = "macos")]
    set_macos_dock_icon();

    // 系统原生菜单栏（File / View / Help）：注册事件转发并挂到窗口；
    // 最近打开历史来自本地配置（layout.json 的 recentFiles）。
    let recent_files = layout::load_recent_files();
    menu::AppMenu::forward_events(proxy.clone());
    let app_menu = match menu::AppMenu::new(&window, &recent_files) {
        Ok(menu) => Some(menu),
        Err(e) => {
            eprintln!("系统菜单初始化失败: {e}");
            None
        }
    };

    // --- wgpu 初始化（enumerate_adapters + block_on(request_device)） ---
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    // wgpu 30：传 Arc 克隆给 surface，surface 持有 window 所有权，闭包也能安全捕获 window。
    let surface = instance
        .create_surface(std::sync::Arc::clone(&window))
        .expect("创建 surface 失败");

    let adapters = block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    // 优先独显 / 集显，避免落到软件渲染适配器（性能瓶颈）。
    let adapter = adapters
        .iter()
        .find(|a| a.get_info().device_type != wgpu::DeviceType::Cpu)
        .cloned()
        .or_else(|| adapters.first().cloned())
        .expect("未找到 GPU adapter（需要支持 Vulkan / DX12 / Metal 的驱动）");

    let adapter_name = adapter.get_info().name;
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("origami-device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        experimental_features: wgpu::ExperimentalFeatures::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
    }))
    .expect("创建 GPU device 失败");

    let caps = surface.get_capabilities(&adapter);
    let surface_format = caps
        .formats
        .iter()
        .copied()
        .find(|f| f.is_srgb())
        .or_else(|| caps.formats.first().copied())
        .expect("surface 未报告任何支持的纹理格式");

    let mut surface_config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format: surface_format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: window.inner_size().width.max(1),
        height: window.inner_size().height.max(1),
        present_mode: caps
            .present_modes
            .first()
            .copied()
            .expect("surface 未报告任何支持的呈现模式"),
        alpha_mode: caps
            .alpha_modes
            .first()
            .copied()
            .expect("surface 未报告任何支持的 alpha 模式"),
        view_formats: vec![],
        desired_maximum_frame_latency: 2,
    };
    surface.configure(&device, &surface_config);

    // M0-T4：3D 舞台（透视相机 + 网格地面），渲染实现在 origami-render。
    let mut stage = origami_render::Stage::new(&device, &queue, surface_config.format);
    let init_size = window.inner_size();
    stage.set_aspect(init_size.width as f32 / init_size.height.max(1) as f32);
    stage.resize(surface_config.width, surface_config.height);

    // --- M0-T5/T6：egui 上下文 + winit 集成 + wgpu 渲染器 ---
    let egui_ctx = egui::Context::default();
    ui::install_ui_fonts(&egui_ctx);
    // egui 0.38 通过回调主动唤醒事件循环；没有它，ControlFlow::Wait 下菜单交互会卡住。
    {
        let proxy = proxy.clone();
        egui_ctx.set_request_repaint_callback(move |_info| {
            let _ = proxy.send_event(AppEvent::RequestRepaint);
        });
    }
    let mut egui_state = egui_winit::State::new(
        egui_ctx.clone(),
        egui::ViewportId::ROOT,
        &window,
        None,
        None,
        Some(device.limits().max_texture_dimension_2d as usize),
    );
    let mut egui_renderer = egui_wgpu::Renderer::new(
        &device,
        surface_config.format,
        egui_wgpu::RendererOptions {
            // 与舞台 pass 的深度附件格式一致（egui 自身不写深度、始终通过深度测试）。
            depth_stencil_format: Some(wgpu::TextureFormat::Depth32Float),
            ..Default::default()
        },
    );
    let mut app_ui = ui::AppUi::default();
    // 启动日志：版本 / GPU / 日志目录（方便排查）。
    app_ui.log_info(format!("origami 启动 v{}", env!("CARGO_PKG_VERSION")));
    app_ui.log_info(format!("GPU adapter: {adapter_name}"));
    if let Some(dir) = app_ui.log_dir().map(|p| p.display().to_string()) {
        app_ui.log_info(format!("日志目录: {dir}"));
    }
    app_ui.log_info(format!(
        "客户区: {}x{}（缩放 {:.2}）",
        surface_config.width,
        surface_config.height,
        window.scale_factor()
    ));
    // 读取应用配置目录的 layout.json：恢复主题 / 各组件显隐，几何在首帧绘制前应用
    // （view → save 手动保存的布局，02 §8.3）。
    app_ui.init_layout(&egui_ctx, app_menu.as_ref());
    // 启动参数：origami-app <svg路径> —— 加载 SVG 原图到悬浮窗（M1 验证用）。
    if let Some(path) = std::env::args().nth(1) {
        match std::fs::read(&path) {
            Ok(svg) => {
                let _ = app_ui.load_svg(&egui_ctx, svg, &path, app_menu.as_ref());
            }
            Err(e) => {
                app_ui.status = format!("读取 {path} 失败: {e}");
                app_ui.log_error(format!("读取 {path} 失败: {e}"));
            }
        }
    }

    // surface 借用 window，闭包不能再捕获 window；只捕获 Copy 的 WindowId。
    // resize 后由 winit 自动派发 RedrawRequested（02 §7 的帧驱动约定）。
    let main_window_id = window.id();
    // 应用窗口尺寸变化：等拖动结束后（200ms 内无新 Resized）记一条日志，避免拖动中刷屏。
    let mut window_resize_pending: Option<(u32, u32, std::time::Instant)> = None;
    let mut window_resize_logged = (surface_config.width, surface_config.height);
    // 初始化全部完成后再显示窗口并请求首帧，避免启动阶段露出未绘制的黑色区域。
    window.set_visible(true);
    window.request_redraw();
    event_loop.run(move |event, elwt| {
        elwt.set_control_flow(ControlFlow::Wait);

        // 先把窗口事件交给 egui（鼠标 / 键盘输入）。
        // repaint 表示 egui 需要下一帧（含首次点击进入 UI 的情形）——必须据此请求重绘，
        // 否则输入只被缓存、界面永不刷新，表现就是"点击没反应"。
        // consumed 只表示 egui 独占该事件，跳过 app 自身逻辑即可。
        if let Event::WindowEvent { window_id, event: ref we } = event {
            if window_id == main_window_id {
                let is_redraw = matches!(we, WindowEvent::RedrawRequested);
                let response = egui_state.on_window_event(&window, we);
                if response.repaint && !is_redraw {
                    window.request_redraw();
                }
                if response.consumed {
                    return;
                }
            }
        }

        match event {
            // egui 请求重绘：经 proxy 唤醒后派发下一帧。
            Event::UserEvent(AppEvent::RequestRepaint) => {
                window.request_redraw();
            }

            Event::UserEvent(AppEvent::OpenSvg(path)) => {
                match std::fs::read(&path) {
                    Ok(svg) => {
                        let label = path.display().to_string();
                        let _ = app_ui.load_svg(&egui_ctx, svg, &label, app_menu.as_ref());
                    }
                    Err(e) => {
                        app_ui.status = format!("读取失败: {e}");
                        app_ui.log_error(format!("读取 {} 失败: {e}", path.display()));
                    }
                }
                window.request_redraw();
            }

            Event::UserEvent(AppEvent::Menu(id)) => {
                if let Some(action) = app_menu
                    .as_ref()
                    .and_then(|menu| menu.action_for(&id))
                {
                    if app_ui.on_menu_action(action, &proxy, app_menu.as_ref(), &egui_ctx) {
                        elwt.exit();
                    } else {
                        window.request_redraw();
                    }
                }
            }

            Event::UserEvent(AppEvent::ExportFrame(format, path)) => {
                let result = app_ui.export_animation(&device, &queue, &mut stage, format, &path);
                match result {
                    Ok(message) => {
                        app_ui.status = message.clone();
                        app_ui.log_info(message);
                    }
                    Err(err) => {
                        app_ui.status = format!("导出失败: {err}");
                        app_ui.log_error(format!("导出失败: {err}"));
                    }
                }
                window.request_redraw();
            }

            // 拖拽 SVG 文件到主舞台：仅接受 .svg（大小写不敏感），复用 OpenSvg 加载路径。
            Event::WindowEvent {
                window_id,
                event: WindowEvent::DroppedFile(path),
                ..
            } if window_id == main_window_id => {
                let is_svg = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("svg"))
                    .unwrap_or(false);
                if is_svg {
                    app_ui.status = format!("拖入文件: {}", path.display());
                    app_ui.log_info(format!("拖入文件: {}", path.display()));
                    let _ = proxy.send_event(AppEvent::OpenSvg(path));
                } else {
                    app_ui.status = format!("不支持的文件类型（仅 SVG）: {}", path.display());
                    app_ui.log_warn(format!("不支持的文件类型（仅 SVG）: {}", path.display()));
                    window.request_redraw();
                }
            }

            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == main_window_id => {
                app_ui.log_info("窗口关闭，退出应用");
                // 先隐藏窗口再退出：避免退出清理（移除原生菜单栏、销毁 swapchain）
                // 过程中窗口仍可见，客户区高度变化露出底部黑色条。
                window.set_visible(false);
                elwt.exit();
            }

            Event::WindowEvent {
                window_id,
                event: WindowEvent::Resized(size),
                ..
            } if window_id == main_window_id => {
                surface_config.width = size.width.max(1);
                surface_config.height = size.height.max(1);
                surface.configure(&device, &surface_config);
                stage.resize(surface_config.width, surface_config.height);
                stage.set_aspect(size.width as f32 / size.height.max(1) as f32);
                window_resize_pending = Some((size.width, size.height, std::time::Instant::now()));
            }

            Event::WindowEvent {
                window_id,
                event:
                    WindowEvent::KeyboardInput {
                        event:
                            KeyEvent {
                                physical_key: PhysicalKey::Code(KeyCode::Escape),
                                state: ElementState::Pressed,
                                ..
                            },
                        ..
                    },
                ..
            } if window_id == main_window_id => {
                app_ui.log_info("Esc 退出应用");
                window.set_visible(false);
                elwt.exit();
            }

            Event::WindowEvent {
                window_id,
                event: WindowEvent::RedrawRequested,
                ..
            } if window_id == main_window_id => {
                // 确保 surface 尺寸与本帧实际客户区一致（原生菜单栏挂载 / 移除、
                // DPI 变化等都可能让客户区与 surface 差一条边，表现为底部黑条）。
                let client = window.inner_size();
                let (cw, ch) = (client.width.max(1), client.height.max(1));
                if (cw, ch) != (surface_config.width, surface_config.height) {
                    surface_config.width = cw;
                    surface_config.height = ch;
                    surface.configure(&device, &surface_config);
                    stage.resize(cw, ch);
                    stage.set_aspect(cw as f32 / ch as f32);
                }
                // surface 丢失/过期时重新配置并在本帧内有限重试，
                // 避免等不到下一次 RedrawRequested 而一直黑屏。
                let mut retries = 0;
                let frame = loop {
                    match surface.get_current_texture() {
                        wgpu::CurrentSurfaceTexture::Success(f)
                        | wgpu::CurrentSurfaceTexture::Suboptimal(f) => break f,
                        wgpu::CurrentSurfaceTexture::Outdated
                        | wgpu::CurrentSurfaceTexture::Lost
                            if retries < 2 =>
                        {
                            surface.configure(&device, &surface_config);
                            retries += 1;
                        }
                        wgpu::CurrentSurfaceTexture::Outdated
                        | wgpu::CurrentSurfaceTexture::Lost => {
                            eprintln!("surface 持续失效，跳过本帧");
                            return;
                        }
                        wgpu::CurrentSurfaceTexture::Timeout
                        | wgpu::CurrentSurfaceTexture::Occluded => return,
                        other => {
                            eprintln!("获取 surface 纹理失败: {other:?}");
                            return;
                        }
                    }
                };
                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());

                // --- egui：收集输入 → 绘制 UI → 生成 paint jobs ---
                let input = egui_state.take_egui_input(&window);
                let mut full_output = egui_ctx.run_ui(input, |_ui| {
                    app_ui.draw(&egui_ctx, &mut stage);
                });
                // 记录 egui 输出的剪贴板写入命令（Ctrl+C 真正触发复制时才会有），
                // 便于排查"按下复制却没生效"卡在哪一步。
                let copy_logs: Vec<String> = full_output
                    .platform_output
                    .commands
                    .iter()
                    .filter_map(|command| match command {
                        egui::OutputCommand::CopyText(text) => {
                            let chars = text.chars().count();
                            let preview: String = text
                                .lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .take(60)
                                .collect();
                            Some(format!("剪贴板: 复制 {chars} 字符（首行: {preview}）"))
                        }
                        _ => None,
                    })
                    .collect();
                egui_state.handle_platform_output(&window, full_output.platform_output.clone());
                if !copy_logs.is_empty() {
                    for line in copy_logs {
                        app_ui.log_info(line);
                    }
                    egui_ctx.request_repaint();
                }
                let paint_jobs = egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
                let screen_desc = egui_wgpu::ScreenDescriptor {
                    size_in_pixels: [surface_config.width, surface_config.height],
                    pixels_per_point: full_output.pixels_per_point,
                };

                // egui 0.38：必须显式应用纹理增量（字体图集等），否则 TexturesDelta
                // 在 drop 时会 panic，且字体纹理缺失导致 UI 不可见。
                for (id, deltas) in &full_output.textures_delta.set {
                    for delta in deltas {
                        egui_renderer.update_texture(&device, &queue, *id, delta);
                    }
                }

                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("origami-encoder"),
                });
                // egui 纹理更新（字体图集等），必须在绘制前提交。
                let egui_commands = egui_renderer.update_buffers(
                    &device,
                    &queue,
                    &mut encoder,
                    &paint_jobs,
                    &screen_desc,
                );

                {
                    let clear = app_ui.theme.clear_color();
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("origami-stage-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: clear[0] as f64,
                                    g: clear[1] as f64,
                                    b: clear[2] as f64,
                                    a: clear[3] as f64,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: stage.depth_view(),
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    stage.render(&mut pass);
                    // egui 画在最上层。
                    egui_renderer.render(&mut pass.forget_lifetime(), &paint_jobs, &screen_desc);
                }

                // 提交 egui 纹理更新命令 + 主渲染命令。
                queue.submit(egui_commands.into_iter().chain(std::iter::once(encoder.finish())));
                // wgpu 30：present 从 SurfaceTexture 移到了 Queue，必须显式调用，
                // 否则 Drop 时会 texture_discard() 导致白屏。
                queue.present(frame);

                // 渲染后释放废弃纹理，并清空 delta（避免 drop 时 panic）。
                for id in &full_output.textures_delta.free {
                    egui_renderer.free_texture(id);
                }
                full_output.textures_delta.clear();
                // 重绘由 egui 的 request_repaint_callback 经 proxy 唤醒，无需主动轮询。
            }

            // 窗口尺寸变化去抖：停止调整 200ms 后把最终尺寸写入日志并刷新日志面板。
            Event::AboutToWait => {
                if let Some((w, h, at)) = window_resize_pending {
                    const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);
                    if at.elapsed() >= DEBOUNCE {
                        window_resize_pending = None;
                        if (w, h) != window_resize_logged {
                            window_resize_logged = (w, h);
                            let (x, y) = window
                                .outer_position()
                                .map(|p| (p.x, p.y))
                                .unwrap_or((0, 0));
                            app_ui.log_info(format!("应用窗口: x={x} y={y} w={w} h={h}"));
                            window.request_redraw();
                        }
                    } else {
                        elwt.set_control_flow(ControlFlow::WaitUntil(at + DEBOUNCE));
                    }
                }
            }

            _ => {}
        }
    })
    .expect("事件循环异常退出");
}
