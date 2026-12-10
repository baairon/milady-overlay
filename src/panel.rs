//! The panel: a small frameless window of the overlay's settings in Remilia's
//! desktop style, drawn with egui on the shared graphics device. Its title and
//! status bars drag it; the close button and Escape hide it.

use crate::{
    assets,
    platform::Rect,
    render::{self, Gpu},
    theme::{self, Kind},
};
use egui::{Key, ViewportId};
use std::sync::Arc;
use winit::{
    dpi::{LogicalSize, PhysicalPosition},
    event::WindowEvent,
    event_loop::ActiveEventLoop,
    window::{Icon, Window, WindowId},
};

/// What the panel shows.
pub struct View<'a> {
    pub show: bool,
    pub click_through: bool,
    pub tracking: bool,
    pub mirror: bool,
    pub scale: f32,
    pub cameras: &'a [String],
    pub camera: usize,
    pub specs: &'a Specs,
    pub saved: &'a str,
    pub archiving: bool,
}

/// What the panel reports: the headline and drawing rate in its status bar,
/// the camera and face in its spec table.
pub struct Specs {
    /// What happened last, such as a model loading.
    pub headline: String,
    pub render: String,
    pub camera: String,
    pub face: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Toggle {
    Show,
    ClickThrough,
    Tracking,
    Mirror,
}

/// What the person asked for in the panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Load(u32),
    BadToken,
    Toggle(Toggle),
    Camera(usize),
    Scale(f32),
    Reset,
    Recenter,
    Archive,
    Hide,
}

const SIZE: (f64, f64) = (320.0, 300.0);

pub struct Panel {
    gpu: &'static Gpu,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    egui: egui_winit::State,
    renderer: egui_wgpu::Renderer,
    shown: bool,
    placed: bool,
    focus: bool,
    /// Height of the drawn content in points, which the window follows.
    content: f32,
    /// The last height asked of the window.
    asked: f32,
    pub token: String,
    /// The size field's text while it is being typed in.
    size_text: String,
    size_editing: bool,
}

impl Panel {
    pub fn new(el: &ActiveEventLoop, icon: Option<Icon>) -> Result<Self, String> {
        let attrs = Window::default_attributes()
            .with_title("Milady Overlay")
            .with_inner_size(LogicalSize::new(SIZE.0, SIZE.1))
            .with_resizable(false)
            .with_decorations(false)
            .with_visible(false)
            .with_window_icon(icon);
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        let gpu = render::gpu()?;
        let surface = gpu.instance.create_surface(window.clone()).map_err(|e| format!("panel: {e}"))?;
        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).or(caps.formats.first().copied());
        let format = format.ok_or("panel: the graphics card cannot draw to this window")?;
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: vec![],
        };
        surface.configure(&gpu.device, &config);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let max_texture = gpu.device.limits().max_texture_dimension_2d as usize;
        let ppp = Some(window.scale_factor() as f32);
        let egui = egui_winit::State::new(ctx, ViewportId::ROOT, &window, ppp, window.theme(), Some(max_texture));
        let renderer = egui_wgpu::Renderer::new(&gpu.device, format, egui_wgpu::RendererOptions::default());
        Ok(Panel {
            gpu,
            window,
            surface,
            config,
            egui,
            renderer,
            shown: false,
            placed: false,
            focus: false,
            content: 0.0,
            asked: 0.0,
            token: String::new(),
            size_text: String::new(),
            size_editing: false,
        })
    }

    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// Shows the panel, the first time in the bottom-right corner of `work`.
    pub fn show(&mut self, work: Rect, token: u32) {
        if !self.placed {
            self.placed = true;
            let size = self.window.outer_size();
            let margin = (16.0 * self.window.scale_factor()) as i32;
            let x = work.right - size.width as i32 - margin;
            let y = work.bottom - size.height as i32 - margin;
            self.window.set_outer_position(PhysicalPosition::new(x.max(work.left), y.max(work.top)));
        }
        self.token = token.to_string();
        self.shown = true;
        self.focus = true;
        self.window.set_visible(true);
        self.window.focus_window();
        self.window.request_redraw();
    }

    pub fn hide(&mut self) {
        self.shown = false;
        self.window.set_visible(false);
    }

    /// Asks for a repaint, for status that changes on its own.
    pub fn refresh(&self) {
        if self.shown {
            self.window.request_redraw();
        }
    }

    /// Takes a window event; a close hides the panel.
    pub fn event(&mut self, ev: &WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => return self.hide(),
            WindowEvent::Resized(size) => {
                (self.config.width, self.config.height) = (size.width.max(1), size.height.max(1));
                self.surface.configure(&self.gpu.device, &self.config);
            }
            _ => {}
        }
        if self.egui.on_window_event(&self.window, ev).repaint {
            self.window.request_redraw();
        }
    }

    /// Draws the panel and returns what was asked for in it.
    pub fn redraw(&mut self, v: &View) -> Vec<Action> {
        let mut actions = Vec::new();
        if !self.shown {
            return actions;
        }
        let input = self.egui.take_egui_input(&self.window);
        let ctx = self.egui.egui_ctx().clone();
        let out = ctx.run_ui(input, |ui| self.ui(ui, v, &mut actions));
        self.egui.handle_platform_output(&self.window, out.platform_output);
        let ppp = out.pixels_per_point;
        let jobs = ctx.tessellate(out.shapes, ppp);
        for (id, deltas) in &out.textures_delta.set {
            for delta in deltas {
                self.renderer.update_texture(&self.gpu.device, &self.gpu.queue, *id, delta);
            }
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.gpu.device, &self.config);
                self.window.request_redraw();
                return actions;
            }
            _ => return actions,
        };
        let view = frame.texture.create_view(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width, self.config.height],
            pixels_per_point: ppp,
        };
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        let mut commands = self.renderer.update_buffers(&self.gpu.device, &self.gpu.queue, &mut enc, &jobs, &screen);
        let [r, g, b, a] = ctx.global_style().visuals.panel_fill.to_normalized_gamma_f32();
        {
            let pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
        }
        commands.push(enc.finish());
        self.gpu.queue.submit(commands);
        self.window.pre_present_notify();
        self.gpu.queue.present(frame);
        for id in &out.textures_delta.free {
            self.renderer.free_texture(id);
        }
        // The window follows its content's height, growing or shrinking at
        // the top so its bottom edge stays where it was placed.
        // A resize may land a frame later, so each new height is asked for once.
        let scale = self.window.scale_factor();
        let height = self.window.inner_size().to_logical::<f64>(scale).height;
        if self.content > 0.0
            && (self.content as f64 - height).abs() > 1.0
            && std::mem::replace(&mut self.asked, self.content) != self.content
        {
            let grow = ((self.content as f64 - height) * scale).round() as i32;
            if let Ok(at) = self.window.outer_position() {
                self.window.set_outer_position(PhysicalPosition::new(at.x, at.y - grow));
            }
            let _ = self.window.request_inner_size(LogicalSize::new(SIZE.0, self.content as f64));
        }
        if out.viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.repaint_delay.is_zero()) {
            self.window.request_redraw();
        }
        actions
    }

    fn ui(&mut self, ui: &mut egui::Ui, v: &View, act: &mut Vec<Action>) {
        // Escape in a text field only leaves the field.
        if ui.input(|i| i.key_pressed(Key::Escape)) && ui.memory(|m| m.focused()).is_none() {
            act.push(Action::Hide);
        }
        let fps = v.specs.render.clone();
        let chrome = theme::window(ui, ("Milady", "Overlay"), (&v.specs.headline, &fps), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let edit = theme::token_field(ui, &mut self.token, 112.0);
                if std::mem::take(&mut self.focus) {
                    edit.request_focus();
                }
                let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if theme::button(ui, "Load", Kind::Primary, true).clicked() || entered {
                    match self.token.trim().parse::<u32>() {
                        Ok(id) if id <= assets::LAST => act.push(Action::Load(id)),
                        _ => act.push(Action::BadToken),
                    }
                }
            });
            self.token.retain(|c| c.is_ascii_digit());
            ui.add_space(12.0);
            egui::Grid::new("toggles").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                let mut check = |ui: &mut egui::Ui, on: bool, text: &str, t: Toggle| {
                    if theme::check(ui, on, text).clicked() {
                        act.push(Action::Toggle(t));
                    }
                };
                check(ui, v.show, "Show", Toggle::Show);
                check(ui, v.click_through, "Click-through", Toggle::ClickThrough);
                ui.end_row();
                check(ui, v.tracking, "Camera tracking", Toggle::Tracking);
                check(ui, v.mirror, "Mirror", Toggle::Mirror);
                ui.end_row();
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                theme::label(ui, "Camera", 46.0);
                if let Some(i) = theme::picker(ui, "camera", v.cameras, v.camera, "No camera found") {
                    act.push(Action::Camera(i));
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                theme::label(ui, "Size", 46.0);
                let (lo, hi) = (crate::overlay::SCALE.0 * 100.0, crate::overlay::SCALE.1 * 100.0);
                let percent = (v.scale * 100.0).round();
                if let Some(p) = theme::slider(ui, percent, (lo, hi), ui.available_width() - 60.0) {
                    let p = p.round();
                    if p != percent {
                        act.push(Action::Scale(p / 100.0));
                    }
                }
                // Typing stays free until Enter or a click elsewhere applies
                // it, clamped once; Escape drops it.
                if !self.size_editing {
                    self.size_text = percent.to_string();
                }
                let field = theme::number_field(ui, &mut self.size_text, "%", 50.0);
                self.size_text.retain(|c| c.is_ascii_digit());
                self.size_editing = field.has_focus();
                let typed = self.size_text.parse::<f32>().ok().map(|p| p.clamp(lo, hi));
                if let Some(p) = typed.filter(|_| field.lost_focus() && !ui.input(|i| i.key_pressed(Key::Escape)))
                    && p != percent
                {
                    act.push(Action::Scale(p / 100.0));
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if theme::button(ui, "Reset position", Kind::Secondary, true).clicked() {
                    act.push(Action::Reset);
                }
                if theme::button(ui, "Recenter face", Kind::Secondary, true).clicked() {
                    act.push(Action::Recenter);
                }
            });
            ui.add_space(12.0);
            theme::table(ui, "Specs", |ui| {
                theme::table_row(ui, 0, "Camera", |ui| theme::value(ui, &v.specs.camera));
                theme::table_row(ui, 1, "Face", |ui| theme::value(ui, &v.specs.face));
                theme::table_row(ui, 2, "Library", |ui| {
                    ui.horizontal(|ui| {
                        theme::value(ui, v.saved);
                        let label = if v.archiving { "Saving..." } else { "Save all" };
                        let button = theme::button(ui, label, Kind::Secondary, !v.archiving);
                        if button.clicked() {
                            act.push(Action::Archive);
                        }
                        button.hovered().then_some("Saves every model, about 19 GB, for offline use")
                    })
                    .inner
                })
            })
        });
        if chrome.drag {
            let _ = self.window.drag_window();
        }
        if chrome.close {
            act.push(Action::Hide);
        }
        self.content = chrome.height.ceil();
    }
}
