//! Remilia's look for the panel, ported to egui from RemiliaNET's sign-in
//! page as the Miladycraft launcher ships it: a PictoChat window, Winamp
//! glossy buttons, Remilia Mincho over Hei, and a few oldnet touches (bevels,
//! a portal-style spec table, a sunken status cell).

use egui::{
    Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Layout, Mesh, Painter, Pos2,
    Rect, Response, Sense, Shadow, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, Visuals,
    epaint::Vertex,
    pos2,
    text::{LayoutJob, TextFormat},
    vec2,
};
use std::sync::Arc;

/// Remilia Mincho, Remilia's display typeface (SIL OFL 1.1).
const MINCHO: &[u8] = include_bytes!("../assets/remilia/RemiliaMincho-Regular.otf");
/// Hei, the body face of RemiliaNET's pages.
const HEI: &[u8] = include_bytes!("../assets/remilia/Hei.ttf");

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// A color at `alpha`, premultiplied as egui wants it.
const fn rgba(hex: u32, alpha: f32) -> Color32 {
    let r = (((hex >> 16) & 0xFF) as f32 * alpha + 0.5) as u8;
    let g = (((hex >> 8) & 0xFF) as f32 * alpha + 0.5) as u8;
    let b = ((hex & 0xFF) as f32 * alpha + 0.5) as u8;
    Color32::from_rgba_premultiplied(r, g, b, (alpha * 255.0 + 0.5) as u8)
}

const BACKGROUND: Color32 = rgb(0xE8E8E8);
const INK: Color32 = rgb(0x333333);
const INK_SOFT: Color32 = rgb(0x5D6370);
const MUTED: Color32 = rgb(0x888888);
const NAVY: Color32 = rgb(0x1E2783);
const BORDER: Color32 = rgb(0xBBBBBB);
const RULE: Color32 = rgb(0x979797);
const STATUS_INK: Color32 = rgb(0x444444);
const SILVER_INK: Color32 = rgb(0x3A4A4D);
const HAIRLINE: Color32 = rgb(0xD0D0D2);

/// A vertical gradient: color stops from top (0) to bottom (1).
type Stops = [(f32, Color32)];

const PICTOCHAT: [(f32, Color32); 2] = [(0.0, rgb(0xF0F0F0)), (1.0, rgb(0xB1AFAF))];
const PRIMARY: [(f32, Color32); 3] = [(0.0, rgb(0x3B49C7)), (0.5, rgb(0x273083)), (1.0, rgb(0x21296C))];
const PRIMARY_HOVER: [(f32, Color32); 3] = [(0.0, rgb(0x6471E6)), (0.5, rgb(0x353F9C)), (1.0, rgb(0x2B3484))];
const SECONDARY: [(f32, Color32); 3] = [(0.0, rgb(0xF0F0F0)), (0.5, rgb(0xC9C9C9)), (1.0, rgb(0x7C7A7A))];
const SECONDARY_HOVER: [(f32, Color32); 3] = [(0.0, rgb(0xF0F0F0)), (0.5, rgb(0xD4D3D3)), (1.0, rgb(0x959393))];
const ROSE: [(f32, Color32); 3] = [(0.0, rgb(0xFAE6EA)), (0.5, rgb(0xE6B5BF)), (1.0, rgb(0xBD7A88))];
const BANNER: [(f32, Color32); 2] = [(0.0, rgb(0x3B49C7)), (1.0, rgb(0x1E2783))];

/// The Remilia Mincho family.
fn mincho(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mincho".into()))
}

/// Hei, the body face.
fn hei(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Loads the fonts and sets the light visuals the widgets here build on.
pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("mincho".into(), Arc::new(FontData::from_static(MINCHO)));
    fonts.font_data.insert("hei".into(), Arc::new(FontData::from_static(HEI)));
    let body = fonts.families.entry(FontFamily::Proportional).or_default();
    body.insert(0, "hei".into());
    let mut display = vec!["mincho".to_string()];
    display.extend(body.iter().cloned());
    fonts.families.insert(FontFamily::Name("mincho".into()), display);
    ctx.set_fonts(fonts);

    let mut v = Visuals::light();
    v.panel_fill = BACKGROUND;
    v.window_fill = rgb(0xFFFFFF);
    v.extreme_bg_color = rgb(0xFFFFFF);
    v.text_edit_bg_color = Some(Color32::TRANSPARENT);
    v.window_stroke = Stroke::new(1.0, RULE);
    v.window_shadow = Shadow { offset: [0, 2], blur: 6, spread: 0, color: rgba(0, 0.3) };
    v.popup_shadow = v.window_shadow;
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(4);
    v.hyperlink_color = NAVY;
    v.selection.bg_fill = NAVY;
    v.selection.stroke = Stroke::new(1.0, rgb(0xFFFFFF));
    v.text_cursor.stroke = Stroke::new(2.0, NAVY);
    let w = &mut v.widgets;
    for (state, ink, fill) in [
        (&mut w.noninteractive, INK, rgb(0xFFFFFF)),
        (&mut w.inactive, SILVER_INK, rgb(0xF5F5F5)),
        (&mut w.hovered, NAVY, rgb(0xE6E8F6)),
        (&mut w.active, NAVY, rgb(0xDADDF2)),
        (&mut w.open, NAVY, rgb(0xE6E8F6)),
    ] {
        state.fg_stroke = Stroke::new(1.0, ink);
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, BORDER);
        state.corner_radius = CornerRadius::same(3);
        state.expansion = 0.0;
    }
    ctx.set_visuals_of(egui::Theme::Light, v);
    ctx.set_theme(egui::ThemePreference::Light);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.interact_size.y = 24.0;
    });
}

/// The color of `stops` at `t`, 0 at the top and 1 at the bottom.
fn color_at(stops: &Stops, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let i = stops.iter().position(|s| s.0 >= t).unwrap_or(stops.len() - 1);
    if i == 0 {
        return stops[0].1;
    }
    let ((t0, a), (t1, b)) = (stops[i - 1], stops[i]);
    let k = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k).round() as u8;
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// A vertical gradient over `rect` with its top corners rounded by
/// `radius.0` and its bottom corners by `radius.1`. It is built from bands at
/// every stop and along the corners, so stops are exact and nothing bleeds
/// past the rounding.
fn gradient_mesh(rect: Rect, radius: (f32, f32), stops: &Stops) -> Mesh {
    let h = rect.height();
    let half = (rect.width() / 2.0).min(h / 2.0);
    let (rt, rb) = (radius.0.min(half), radius.1.min(half));
    let mut ys: Vec<f32> = stops.iter().map(|s| rect.top() + s.0 * h).collect();
    for i in 0..=8 {
        let k = i as f32 / 8.0;
        ys.extend([rect.top() + rt * k, rect.bottom() - rb * k]);
    }
    ys.retain(|y| (rect.top()..=rect.bottom()).contains(y));
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.01);
    let inset = |y: f32| {
        let (r, d) = if y < rect.top() + rt {
            (rt, rect.top() + rt - y)
        } else if y > rect.bottom() - rb {
            (rb, y - (rect.bottom() - rb))
        } else {
            return 0.0;
        };
        r - (r * r - d * d).max(0.0).sqrt()
    };
    let mut mesh = Mesh::default();
    for (row, &y) in ys.iter().enumerate() {
        let color = color_at(stops, (y - rect.top()) / h);
        let x = inset(y);
        for px in [rect.left() + x, rect.right() - x] {
            mesh.vertices.push(Vertex { pos: pos2(px, y), uv: egui::epaint::WHITE_UV, color });
        }
        if row > 0 {
            let b = (row as u32 - 1) * 2;
            mesh.indices.extend([b, b + 1, b + 2, b + 1, b + 3, b + 2]);
        }
    }
    mesh
}

fn gradient(painter: &Painter, rect: Rect, radius: (f32, f32), stops: &Stops) {
    painter.add(gradient_mesh(rect, radius, stops));
}

/// One run of text with letter spacing, as a layout job.
fn job(text: &str, font: FontId, color: Color32, spacing: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, TextFormat { font_id: font, color, extra_letter_spacing: spacing, ..Default::default() });
    job
}

/// Draws laid-out text anchored at `at`, over a soft shadow when given one
/// (offset, blur radius, color), and returns where it went.
fn text(painter: &Painter, at: Pos2, align: Align2, job: LayoutJob, shadow: Option<(Vec2, f32, Color32)>) -> Rect {
    let galley = painter.layout_job(job);
    let rect = align.anchor_size(at, galley.size());
    if let Some((offset, blur, color)) = shadow {
        let taps: &[Vec2] = if blur < 1.5 {
            &[Vec2::ZERO]
        } else {
            &[
                vec2(0.0, 0.0),
                vec2(-0.3, 0.0),
                vec2(0.3, 0.0),
                vec2(0.0, -0.3),
                vec2(0.0, 0.3),
                vec2(-0.25, -0.25),
                vec2(0.25, -0.25),
                vec2(-0.25, 0.25),
                vec2(0.25, 0.25),
            ]
        };
        let each = if taps.len() == 1 { color } else { color.gamma_multiply(0.16) };
        for tap in taps {
            painter.galley_with_override_text_color(rect.min + offset + *tap * blur, galley.clone(), each);
        }
    }
    painter.galley(rect.min, galley, Color32::PLACEHOLDER);
    rect
}

/// The 1 px highlight a glossy control carries along its top and left edge.
fn highlight(painter: &Painter, rect: Rect, radius: f32, alpha: f32) {
    let s = Stroke::new(1.0, rgba(0xFFFFFF, alpha));
    let (l, t) = (rect.left() + 1.5, rect.top() + 1.5);
    painter.line_segment([pos2(rect.left() + radius, t), pos2(rect.right() - radius, t)], s);
    painter.line_segment([pos2(l, rect.top() + radius), pos2(l, rect.bottom() - radius)], s);
}

/// An oldnet sunken edge: dark along the top and left, light along the
/// bottom and right.
fn sunken(painter: &Painter, rect: Rect) {
    let (dark, light) = (Stroke::new(1.0, rgba(0x000000, 0.22)), Stroke::new(1.0, rgba(0xFFFFFF, 0.8)));
    let r = rect.shrink(0.5);
    painter.line_segment([r.left_bottom(), r.left_top()], dark);
    painter.line_segment([r.left_top(), r.right_top()], dark);
    painter.line_segment([r.right_top(), r.right_bottom()], light);
    painter.line_segment([r.right_bottom(), r.left_bottom()], light);
}

// The PictoChat window.

/// What the window chrome reported this frame.
pub struct Chrome {
    /// The title or status bar was pressed, to drag the window.
    pub drag: bool,
    pub close: bool,
    /// Height of everything drawn, in points.
    pub height: f32,
}

const TITLE: f32 = 30.0;
const STATUS: f32 = 20.0;
const PAD: f32 = 14.0;

/// Draws the PictoChat window edge to edge: the title bar, a body filled by
/// `add`, and the status bar with a caps note on the left and a sunken cell
/// on the right. Like an old browser's, the note shows what the hovered
/// control does when `add` returns a description of it.
pub fn window(
    ui: &mut Ui,
    title: (&str, &str),
    status: (&str, &str),
    add: impl FnOnce(&mut Ui) -> Option<&'static str>,
) -> Chrome {
    let full = ui.max_rect();
    let bar = Rect::from_min_size(full.min, vec2(full.width(), TITLE));
    let strip = ui.interact(bar, ui.scope_id().with("title"), Sense::click_and_drag());
    let painter = ui.painter();
    gradient(painter, Rect::from_min_max(bar.min, bar.max - vec2(0.0, 2.0)), (0.0, 0.0), &PICTOCHAT);
    painter.rect_filled(Rect::from_min_max(bar.left_bottom() - vec2(0.0, 2.0), bar.right_bottom()), 0.0, RULE);
    let mut heading = job(title.0, hei(16.0), NAVY, 0.0);
    let rest = TextFormat { font_id: hei(16.0), color: INK, ..Default::default() };
    heading.append(&format!(" {}", title.1), 0.0, rest);
    let shadow = Some((vec2(0.0, 1.0), 1.0, rgba(0x000000, 0.2)));
    text(painter, bar.left_center() + vec2(PAD, -1.0), Align2::LEFT_CENTER, heading, shadow);
    let close = close_button(ui, Rect::from_center_size(bar.right_center() - vec2(18.0, 1.0), vec2(22.0, 19.0)));

    let ground = ui.painter().add(Shape::Noop);
    let inner =
        Rect::from_min_max(pos2(full.left() + PAD, bar.bottom() + PAD), pos2(full.right() - PAD, f32::INFINITY));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    let hovered = add(&mut child);
    let body = Rect::from_min_max(bar.left_bottom(), pos2(full.right(), child.min_rect().bottom() + PAD));
    let painter = ui.painter();
    painter.set(ground, Shape::rect_filled(body, 0.0, BACKGROUND));

    let bar = Rect::from_min_size(body.left_bottom(), vec2(full.width(), STATUS));
    let foot = ui.interact(bar, ui.scope_id().with("status"), Sense::drag());
    let painter = ui.painter();
    gradient(painter, bar, (0.0, 0.0), &PICTOCHAT);
    painter.line_segment([bar.left_top(), bar.right_top()], Stroke::new(1.0, RULE));
    let caps = |s: &str| job(&s.to_uppercase(), hei(9.0), STATUS_INK, 0.63);
    let bullet = Rect::from_center_size(bar.left_center() + vec2(PAD - 1.5, 0.0), Vec2::splat(5.0));
    painter.rect_filled(bullet, 1.0, rgba(0x000000, 0.5));
    text(
        painter,
        bar.left_center() + vec2(PAD + 6.0, 0.0),
        Align2::LEFT_CENTER,
        caps(hovered.unwrap_or(status.0)),
        None,
    );
    let right = painter.layout_job(caps(status.1));
    let cell = Rect::from_min_max(
        pos2(bar.right() - 8.0 - right.size().x - 12.0, bar.top() + 3.0),
        pos2(bar.right() - 8.0, bar.bottom() - 3.0),
    );
    painter.rect_filled(cell, 0.0, rgba(0xFFFFFF, 0.3));
    sunken(painter, cell);
    painter.galley(cell.center() - right.size() / 2.0, right, Color32::PLACEHOLDER);

    let edge = Rect::from_min_max(full.min, bar.max);
    painter.rect_stroke(edge, 0.0, Stroke::new(1.0, rgb(0x75757A)), StrokeKind::Inside);
    Chrome { drag: strip.drag_started() || foot.drag_started(), close, height: edge.height() }
}

fn close_button(ui: &mut Ui, rect: Rect) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with("close"), Sense::click());
    let rect = if resp.is_pointer_button_down_on() { rect.translate(vec2(0.0, 1.0)) } else { rect };
    let painter = ui.painter();
    gradient(painter, rect, (4.0, 4.0), if resp.hovered() { &ROSE } else { &SECONDARY });
    highlight(painter, rect, 4.0, 0.6);
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, rgba(0x505050, 0.5)), StrokeKind::Inside);
    let (c, d) = (rect.center(), 3.5);
    let x = Stroke::new(1.6, SILVER_INK);
    painter.line_segment([c + vec2(-d, -d), c + vec2(d, d)], x);
    painter.line_segment([c + vec2(-d, d), c + vec2(d, -d)], x);
    resp.clicked()
}

// Widgets.

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The one primary action of a form.
    Primary,
    Secondary,
}

/// A Winamp glossy button, as RemiliaNET draws them.
pub fn button(ui: &mut Ui, label: &str, kind: Kind, enabled: bool) -> Response {
    let (font, height, pad) = match kind {
        Kind::Primary => (mincho(16.0), 30.0, 16.0),
        Kind::Secondary => (mincho(13.0), 24.0, 10.0),
    };
    let galley = ui.painter().layout_no_wrap(label.into(), font, Color32::WHITE);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 2.0 * pad, height), sense);
    let rect = if resp.is_pointer_button_down_on() { rect.translate(vec2(0.0, 1.0)) } else { rect };
    let painter = ui.painter();
    let (radius, hover) = (5.0, resp.hovered() && enabled);
    let (stops, edge, ink, glow): (&Stops, _, _, _) = match kind {
        Kind::Primary => {
            (if hover { &PRIMARY_HOVER } else { &PRIMARY }, rgba(0x0064B4, 0.4), Color32::WHITE, rgba(0x003C88, 0.4))
        }
        Kind::Secondary => {
            (if hover { &SECONDARY_HOVER } else { &SECONDARY }, rgba(0x505050, 0.4), SILVER_INK, rgba(0xFFFFFF, 0.4))
        }
    };
    painter.add(Shadow { offset: [0, 1], blur: 3, spread: 0, color: rgba(0x000000, 0.3) }.as_shape(rect, radius));
    gradient(painter, rect, (radius, radius), stops);
    highlight(painter, rect, radius, 0.6);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, edge), StrokeKind::Inside);
    if !enabled {
        painter.rect_filled(rect, radius, rgba(0xE8E8E8, 0.45));
    }
    let at = rect.center() - galley.size() / 2.0 - vec2(0.0, 1.0);
    let ink = if enabled { ink } else { MUTED };
    painter.galley_with_override_text_color(at + vec2(0.0, 1.0), galley.clone(), glow);
    painter.galley_with_override_text_color(at, galley, ink);
    resp
}

/// A white token field with an oldnet sunken edge, as tall as a primary
/// button, with `#` drawn in front of the digits.
pub fn token_field(ui: &mut Ui, token: &mut String, width: f32) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, Color32::WHITE);
    sunken(painter, rect.shrink(1.0));
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    painter.text(rect.left_center() + vec2(9.0, 0.0), Align2::LEFT_CENTER, "#", mincho(16.0), MUTED);
    let field = Rect::from_min_max(rect.min + vec2(22.0, 0.0), rect.max - vec2(6.0, 0.0));
    let edit = egui::TextEdit::singleline(token)
        .frame(egui::Frame::NONE)
        .font(mincho(16.0))
        .text_color(NAVY)
        .char_limit(5)
        .align(Align2::LEFT_CENTER)
        .hint_text("6749");
    ui.put(field, edit)
}

/// A Winamp silver check box with a navy tick, and its label in Hei.
pub fn check(ui: &mut Ui, on: bool, label: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(label.into(), hei(13.0), INK);
    let size = vec2(15.0 + 8.0 + galley.size().x, galley.size().y.max(18.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let b = Rect::from_min_size(pos2(rect.left(), rect.center().y - 7.5), Vec2::splat(15.0));
    let painter = ui.painter();
    gradient(painter, b, (3.0, 3.0), if resp.hovered() { &SECONDARY_HOVER } else { &SECONDARY });
    highlight(painter, b, 3.0, 0.7);
    painter.rect_stroke(b, 3.0, Stroke::new(1.0, rgba(0x505050, 0.55)), StrokeKind::Inside);
    if on {
        let tick = vec![
            pos2(b.left() + 3.5, b.center().y),
            pos2(b.left() + 6.5, b.bottom() - 3.5),
            pos2(b.right() - 3.0, b.top() + 3.0),
        ];
        painter.add(Shape::line(tick, Stroke::new(2.2, NAVY)));
    }
    let ink = if resp.hovered() { NAVY } else { INK };
    painter.galley_with_override_text_color(
        pos2(b.right() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
    resp
}

/// A small field label in Hei.
pub fn label(ui: &mut Ui, text: &str, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 18.0), Sense::hover());
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, hei(12.5), INK_SOFT);
}

/// A drop-down drawn as a Winamp silver button. Returns the index picked.
pub fn picker(ui: &mut Ui, id: &str, items: &[String], current: usize, empty: &str) -> Option<usize> {
    let mut picked = None;
    let under = ui.painter().add(Shape::Noop);
    let width = ui.available_width();
    let name = items.get(current).map_or(empty, String::as_str);
    let base = ui.visuals().clone();
    let resp = ui
        .scope(|ui| {
            ui.spacing_mut().interact_size.y = 24.0;
            let w = &mut ui.visuals_mut().widgets;
            for s in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                s.weak_bg_fill = Color32::TRANSPARENT;
                s.bg_fill = Color32::TRANSPARENT;
                s.bg_stroke = Stroke::NONE;
                s.fg_stroke.color = SILVER_INK;
            }
            let text = egui::RichText::new(name).font(mincho(13.0)).color(SILVER_INK);
            egui::ComboBox::from_id_salt(id).selected_text(text).width(width - 2.0).height(240.0).show_ui(ui, |ui| {
                *ui.visuals_mut() = base;
                for (i, item) in items.iter().enumerate() {
                    if ui.selectable_label(i == current, egui::RichText::new(item).font(hei(13.0))).clicked() {
                        picked = Some(i);
                    }
                }
            })
        })
        .inner
        .response;
    let (rect, hover) = (resp.rect, resp.hovered());
    let painter = ui.painter();
    let shadow = Shadow { offset: [0, 1], blur: 3, spread: 0, color: rgba(0x000000, 0.25) }.as_shape(rect, 5);
    let fill = gradient_mesh(rect, (5.0, 5.0), if hover { &SECONDARY_HOVER } else { &SECONDARY });
    painter.set(under, Shape::Vec(vec![Shape::Rect(shadow), Shape::mesh(fill)]));
    highlight(painter, rect, 5.0, 0.6);
    painter.rect_stroke(rect, 5.0, Stroke::new(1.0, rgba(0x505050, 0.4)), StrokeKind::Inside);
    picked
}

/// A slider on a sunken rail with a cobalt fill and a silver thumb. Returns
/// the new value while it is dragged or clicked.
pub fn slider(ui: &mut Ui, value: f32, range: (f32, f32), width: f32) -> Option<f32> {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click_and_drag());
    let rail = Rect::from_center_size(rect.center(), vec2(rect.width() - 12.0, 6.0));
    let t = ((value - range.0) / (range.1 - range.0)).clamp(0.0, 1.0);
    let painter = ui.painter();
    painter.rect_filled(rail, 3.5, rgb(0xCFCFD3));
    sunken(painter, rail);
    let x = rail.left() + rail.width() * t;
    if x > rail.left() + 1.0 {
        gradient(painter, Rect::from_min_max(rail.min, pos2(x, rail.bottom())), (3.5, 3.5), &PRIMARY);
    }
    painter.rect_stroke(rail, 3.5, Stroke::new(1.0, RULE), StrokeKind::Inside);
    let thumb = Rect::from_center_size(pos2(x, rail.center().y), vec2(10.0, 17.0));
    let hover = resp.hovered() || resp.dragged();
    painter.add(Shadow { offset: [0, 1], blur: 3, spread: 0, color: rgba(0x000000, 0.3) }.as_shape(thumb, 3));
    gradient(painter, thumb, (3.0, 3.0), if hover { &SECONDARY_HOVER } else { &SECONDARY });
    highlight(painter, thumb, 3.0, 0.7);
    painter.rect_stroke(thumb, 3.0, Stroke::new(1.0, rgba(0x505050, 0.55)), StrokeKind::Inside);
    for dy in [-2.5, 0.0, 2.5] {
        let y = thumb.center().y + dy;
        let grip = Stroke::new(1.0, rgba(0x505050, 0.45));
        painter.line_segment([pos2(thumb.left() + 3.5, y), pos2(thumb.right() - 3.5, y)], grip);
    }
    let at = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked())?;
    let t = ((at.x - rail.left()) / rail.width()).clamp(0.0, 1.0);
    Some(range.0 + (range.1 - range.0) * t)
}

/// A sunken white field for a whole number in navy Mincho, with `suffix`
/// drawn after the digits. It only edits the text; the caller decides when to
/// apply it.
pub fn number_field(ui: &mut Ui, text: &mut String, suffix: &str, width: f32) -> Response {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::WHITE);
    sunken(painter, rect.shrink(1.0));
    let suffix_w = painter.layout_no_wrap(suffix.into(), mincho(13.0), NAVY).size().x;
    let digits = Rect::from_min_max(rect.min + vec2(6.0, 0.0), rect.max - vec2(8.0 + suffix_w, 0.0));
    let edit = egui::TextEdit::singleline(text)
        .frame(egui::Frame::NONE)
        .font(mincho(13.0))
        .text_color(NAVY)
        .char_limit(3)
        .align(Align2::RIGHT_CENTER);
    let resp = ui.put(digits, edit);
    let painter = ui.painter();
    painter.text(rect.right_center() - vec2(6.0, 0.0), Align2::RIGHT_CENTER, suffix, mincho(13.0), NAVY);
    let edge = if resp.has_focus() || resp.hovered() { NAVY } else { BORDER };
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0, edge), StrokeKind::Inside);
    resp
}

/// Mincho value text in navy.
pub fn value(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).font(mincho(12.5)).color(NAVY)).wrap());
}

const LABEL: f32 = 66.0;

/// The header bar of an oldnet portal box: white Mincho caps on cobalt.
fn table_header(ui: &mut Ui, title: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
    let painter = ui.painter();
    gradient(painter, rect, (3.0, 0.0), &BANNER);
    highlight(painter, rect, 3.0, 0.35);
    let bullet = Rect::from_center_size(rect.left_center() + vec2(11.0, 0.0), Vec2::splat(5.0));
    painter.rect_filled(bullet, 1.0, rgba(0xFFFFFF, 0.75));
    let job = job(&title.to_uppercase(), mincho(12.0), Color32::WHITE, 1.2);
    let shadow = Some((vec2(0.0, 1.0), 1.0, rgba(0x000830, 0.5)));
    text(painter, rect.left_center() + vec2(20.0, 0.0), Align2::LEFT_CENTER, job, shadow);
}

/// One row of a portal box: a caps label cell and a value cell filled by
/// `add`. Rows alternate their ground and are ruled like an old table.
pub fn table_row<R>(ui: &mut Ui, index: usize, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    let top = ui.cursor().min;
    let ground = ui.painter().add(Shape::Noop);
    let cell = Rect::from_min_max(pos2(top.x + LABEL + 9.0, top.y + 4.0), pos2(top.x + width - 6.0, f32::INFINITY));
    let mut child = ui.new_child(UiBuilder::new().max_rect(cell).layout(Layout::top_down(Align::Min)));
    child.spacing_mut().item_spacing = vec2(8.0, 4.0);
    let out = add(&mut child);
    let row = Rect::from_min_size(top, vec2(width, (child.min_rect().height() + 8.0).max(22.0)));
    ui.allocate_rect(row, Sense::hover());
    let fill = if index.is_multiple_of(2) { rgb(0xFFFFFF) } else { rgb(0xF4F4F6) };
    let rule = Stroke::new(1.0, HAIRLINE);
    let divide = row.left() + LABEL;
    ui.painter().set(
        ground,
        Shape::Vec(vec![
            Shape::rect_filled(row, 0.0, fill),
            Shape::rect_filled(Rect::from_min_size(row.min, vec2(LABEL, row.height())), 0.0, rgba(0x1E2783, 0.05)),
            Shape::line_segment([pos2(divide, row.top()), pos2(divide, row.bottom())], rule),
            Shape::line_segment([pos2(row.left(), row.bottom() - 0.5), pos2(row.right(), row.bottom() - 0.5)], rule),
        ]),
    );
    let caps = job(&label.to_uppercase(), hei(9.0), STATUS_INK, 0.63);
    text(ui.painter(), pos2(row.left() + 9.0, row.center().y), Align2::LEFT_CENTER, caps, None);
    out
}

/// An oldnet portal box: a ruled table under a cobalt header.
pub fn table<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .stroke(Stroke::new(1.0, RULE))
        .corner_radius(CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 })
        .inner_margin(1)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_width(ui.available_width());
            table_header(ui, title);
            add(ui)
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradients_hit_their_stops_and_blend_between() {
        assert_eq!(color_at(&SECONDARY, 0.0), rgb(0xF0F0F0));
        assert_eq!(color_at(&SECONDARY, 0.5), rgb(0xC9C9C9));
        assert_eq!(color_at(&SECONDARY, 1.0), rgb(0x7C7A7A));
        assert_eq!(color_at(&PICTOCHAT, 0.5), Color32::from_rgb(0xD1, 0xD0, 0xD0));
        assert_eq!(color_at(&SECONDARY, -1.0), color_at(&SECONDARY, 0.0));
        let fade = [(0.0, rgba(0xFFFFFF, 0.4)), (1.0, Color32::TRANSPARENT)];
        assert_eq!(color_at(&fade, 0.5).a(), 51);
    }

    #[test]
    fn both_typefaces_load_and_lay_out() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut widths = (0.0, 0.0);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let p = ui.painter();
            widths = (
                p.layout_no_wrap("MILADY OVERLAY".into(), mincho(20.0), INK).size().x,
                p.layout_no_wrap("Camera tracking".into(), hei(13.0), INK).size().x,
            );
        });
        // No renderer takes the font atlas here, and egui checks that its
        // uploads are not dropped unhandled.
        out.textures_delta.clear();
        assert!(widths.0 > 80.0 && widths.1 > 50.0, "text measured {widths:?} points wide");
    }
}
