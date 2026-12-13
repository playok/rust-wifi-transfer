//! Native GUI (egui). Drag files/folders anywhere onto the window to send.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Painter,
    Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
};

use rust_wifi_transfer::config::{CollisionPolicy, Config, SharedConfig};
use rust_wifi_transfer::events::{AppEvent, Direction, PeerInfo};
use rust_wifi_transfer::i18n::{self, Language};
use rust_wifi_transfer::identity::Identity;
use rust_wifi_transfer::runtime::{Command, RuntimeHandle, RuntimeInfo};
use rust_wifi_transfer::util;
use rust_wifi_transfer::{t, tf, tfn};

const BG_TOP: Color32 = Color32::from_rgb(9, 13, 22);
const BG_BOTTOM: Color32 = Color32::from_rgb(14, 20, 32);
const BG: Color32 = Color32::from_rgb(11, 15, 24);
const CARD: Color32 = Color32::from_rgb(21, 28, 41);
const CARD_HI: Color32 = Color32::from_rgb(29, 39, 56);
const CARD_LO: Color32 = Color32::from_rgb(16, 22, 34);
const LINE: Color32 = Color32::from_rgb(42, 54, 73);
const TEXT: Color32 = Color32::from_rgb(236, 242, 251);
const DIM: Color32 = Color32::from_rgb(143, 158, 181);
const FAINT: Color32 = Color32::from_rgb(95, 110, 134);
const ACCENT: Color32 = Color32::from_rgb(84, 166, 255);
const ACCENT_2: Color32 = Color32::from_rgb(139, 124, 255);
const CYAN: Color32 = Color32::from_rgb(70, 218, 205);
const OK: Color32 = Color32::from_rgb(68, 212, 155);
const WARN: Color32 = Color32::from_rgb(247, 186, 86);
const ERR: Color32 = Color32::from_rgb(255, 116, 126);

struct PeerUi {
    info: PeerInfo,
    manual: bool,
}

struct TransferUi {
    id: u64,
    direction: Direction,
    peer_name: String,
    total_bytes: u64,
    total_files: u32,
    bytes_done: u64,
    files_done: u32,
    started: Instant,
    speed: f64,
    last_bytes: u64,
    last_time: Instant,
    done: bool,
    ok: bool,
    message: String,
    target: Option<PathBuf>,
    sample: Vec<String>,
    canceling: bool,
    elapsed: Option<Duration>,
}

struct PendingSend {
    id: u64,
    peer_id: String,
    peer_name: String,
    paths: Vec<PathBuf>,
}

struct QueuedSend {
    peer_id: String,
    peer_name: String,
    paths: Vec<PathBuf>,
    pin: Option<String>,
}

struct LabJob {
    bench_id: u64,
    plain: bool,
    parallel: u16,
    range_mb: u32,
}

struct LabCurrent {
    bench_id: u64,
    plain: bool,
    parallel: u16,
    range_mb: u32,
    bytes_done: u64,
    total_bytes: u64,
    started: Instant,
    speed: f64,
}

struct LabResultUi {
    plain: bool,
    parallel: u16,
    range_mb: u32,
    elapsed_ms: u64,
    throughput_bps: f64,
    ok: bool,
    message: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PinKind {
    Send,
    Connect,
}

#[derive(Clone)]
struct PinDialog {
    kind: PinKind,
    /// Transfer id (send) or connect id (peer-list connect).
    id: u64,
    peer_id: String,
    peer_name: String,
    pin: String,
    error: Option<String>,
}

#[derive(Clone)]
struct Connecting {
    id: u64,
    peer_id: String,
}

pub struct App {
    identity: Identity,
    cfg: SharedConfig,
    cfg_path: PathBuf,
    events: Receiver<AppEvent>,
    runtime: RuntimeHandle,
    info: RuntimeInfo,
    peers: HashMap<String, PeerUi>,
    /// Peers authenticated with their PIN during this app run.
    connected: HashSet<String>,
    selected_peer: Option<String>,
    transfers: Vec<TransferUi>,
    send_queue: VecDeque<QueuedSend>,
    pending: Option<PendingSend>,
    pin_dialog: Option<PinDialog>,
    connecting: Option<Connecting>,
    /// Files waiting for a first-time pairing: (peer_id, paths).
    after_connect_paths: Option<(String, Vec<PathBuf>)>,
    path_chooser: Option<Vec<PathBuf>>,
    manual_open: bool,
    manual_addr: String,
    manual_msg: Option<String>,
    settings_open: bool,
    draft: Config,
    settings_msg: Option<String>,
    sendto_msg: Option<(bool, String)>,
    lab_open: bool,
    lab_peer_id: Option<String>,
    lab_size_mb: u64,
    lab_noise: bool,
    lab_plain: bool,
    lab_parallels: [bool; 5],
    lab_ranges: [bool; 4],
    lab_runs: VecDeque<LabJob>,
    lab_current: Option<LabCurrent>,
    lab_results: Vec<LabResultUi>,
    lab_running: bool,
    lab_msg: Option<String>,
    lab_show_all: bool,
    logs: VecDeque<(String, String)>,
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn gradient_rect(p: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i + 1, i + 3, i + 2);
    p.add(egui::Shape::mesh(mesh));
}

fn soft_glow(p: &Painter, center: Pos2, radius: f32, color: Color32, strength: u8) {
    for i in 0..16 {
        let t = i as f32 / 15.0;
        let r = radius * (1.0 - 0.055 * t);
        let a = (strength as f32 * (0.12 + 0.88 * t)) as u8;
        p.circle_filled(center, r, with_alpha(color, a));
    }
}

fn paint_background(ui: &egui::Ui) {
    let rect = ui.ctx().content_rect();
    let p = ui.painter();
    gradient_rect(p, rect, BG_TOP, BG_BOTTOM);
    soft_glow(
        p,
        pos2(rect.right() - 60.0, rect.top() + 50.0),
        360.0,
        ACCENT_2,
        8,
    );
    soft_glow(
        p,
        pos2(rect.left() + 110.0, rect.bottom() - 40.0),
        320.0,
        CYAN,
        6,
    );
    p.line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(1.0, with_alpha(ACCENT, 16)),
    );
}

fn brand_mark(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let p = ui.painter();
    let radius = CornerRadius::same((size * 0.30) as u8);
    p.rect_filled(rect, radius, Color32::from_rgb(22, 31, 47));
    p.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, with_alpha(ACCENT, 120)),
        StrokeKind::Inside,
    );
    soft_glow(p, rect.center(), size * 0.66, ACCENT, 12);

    let c = rect.center();
    let left = pos2(c.x - size * 0.23, c.y - size * 0.10);
    let right = pos2(c.x + size * 0.23, c.y - size * 0.10);
    let left2 = pos2(c.x - size * 0.23, c.y + size * 0.10);
    let right2 = pos2(c.x + size * 0.23, c.y + size * 0.10);
    let stroke = Stroke::new(size * 0.045, Color32::WHITE);
    p.line_segment([left, right], stroke);
    p.line_segment([right2, left2], Stroke::new(size * 0.045, ACCENT_2));
    let head = size * 0.10;
    p.line_segment([right, pos2(right.x - head, right.y - head * 0.8)], stroke);
    p.line_segment([right, pos2(right.x - head, right.y + head * 0.8)], stroke);
    p.line_segment(
        [left2, pos2(left2.x + head, left2.y - head * 0.8)],
        Stroke::new(size * 0.045, ACCENT_2),
    );
    p.line_segment(
        [left2, pos2(left2.x + head, left2.y + head * 0.8)],
        Stroke::new(size * 0.045, ACCENT_2),
    );
    p.circle_filled(left, size * 0.045, ACCENT);
    p.circle_filled(right2, size * 0.045, ACCENT_2);
}

fn peer_color(seed: &str) -> Color32 {
    const PALETTE: [Color32; 5] = [
        Color32::from_rgb(88, 166, 255),
        Color32::from_rgb(139, 124, 255),
        Color32::from_rgb(67, 209, 181),
        Color32::from_rgb(245, 184, 92),
        Color32::from_rgb(238, 124, 186),
    ];
    let mut h: u32 = 2_166_136_261;
    for b in seed.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16_777_619);
    }
    PALETTE[(h as usize) % PALETTE.len()]
}

fn avatar(ui: &mut egui::Ui, seed: &str, name: &str, size: f32, online: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let c = rect.center();
    let color = peer_color(seed);
    let p = ui.painter();
    p.circle_filled(c, size * 0.5, with_alpha(color, 36));
    p.circle_filled(c, size * 0.5 - 1.5, color);
    let initial = name
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    p.text(
        c,
        Align2::CENTER_CENTER,
        initial,
        FontId::proportional(size * 0.42),
        Color32::WHITE,
    );
    if online {
        let dot = pos2(rect.right() - 4.0, rect.bottom() - 4.0);
        p.circle_filled(dot, 5.0, BG);
        p.circle_filled(dot, 3.2, OK);
    }
}

fn pill(ui: &mut egui::Ui, text: impl Into<String>, color: Color32) {
    let text = text.into();
    egui::Frame::NONE
        .fill(with_alpha(color, 18))
        .stroke(Stroke::new(1.0, with_alpha(color, 55)))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.0).color(color));
        });
}

fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .fill(with_alpha(color, 16))
        .stroke(Stroke::new(1.0, with_alpha(color, 55)))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            // The header uses right-to-left layout; add text first so the dot
            // ends up on the left in screen order.
            ui.horizontal(|ui| {
                ui.label(RichText::new(text).size(11.0).color(color));
                let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.2, color);
            });
        });
}

/// Points along a rounded-rect outline for a sweep animation.
/// `from`/`to` are fractions of the perimeter (clockwise from top-left).
fn rounded_rect_path(rect: Rect, radius: f32, from: f32, to: f32, steps: usize) -> Vec<Pos2> {
    let r = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    let (x0, y0, x1, y1) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let straight_w = (rect.width() - 2.0 * r).max(0.0);
    let straight_h = (rect.height() - 2.0 * r).max(0.0);
    let arc = std::f32::consts::FRAC_PI_2 * r;
    let total = 2.0 * straight_w + 2.0 * straight_h + 4.0 * arc;
    if total <= f32::EPSILON {
        return vec![rect.center()];
    }
    let point = |d: f32| -> Pos2 {
        let mut d = d.clamp(0.0, total);
        if d <= straight_w {
            return pos2(x0 + r + d, y0);
        }
        d -= straight_w;
        if d <= arc {
            let a = -std::f32::consts::FRAC_PI_2 + d / r;
            return pos2(x1 - r + r * a.cos(), y0 + r + r * a.sin());
        }
        d -= arc;
        if d <= straight_h {
            return pos2(x1, y0 + r + d);
        }
        d -= straight_h;
        if d <= arc {
            let a = d / r;
            return pos2(x1 - r + r * a.cos(), y1 - r + r * a.sin());
        }
        d -= arc;
        if d <= straight_w {
            return pos2(x1 - r - d, y1);
        }
        d -= straight_w;
        if d <= arc {
            let a = std::f32::consts::FRAC_PI_2 + d / r;
            return pos2(x0 + r + r * a.cos(), y1 - r + r * a.sin());
        }
        d -= arc;
        if d <= straight_h {
            return pos2(x0, y1 - r - d);
        }
        d -= straight_h;
        let a = std::f32::consts::PI + (d / r).min(std::f32::consts::FRAC_PI_2);
        pos2(x0 + r + r * a.cos(), y0 + r + r * a.sin())
    };

    let n = steps.max(2);
    let from = from.clamp(0.0, 1.0);
    let to = to.clamp(0.0, 1.0);
    (0..=n)
        .map(|i| point((from + (to - from) * i as f32 / n as f32) * total))
        .collect()
}

/// PIN chip with a 30 second border sweep that completes exactly when the PIN
/// rotates.
fn pin_chip(ui: &mut egui::Ui, pin: &str, secs: Option<f32>) {
    let resp = egui::Frame::NONE
        .fill(with_alpha(WARN, 14))
        .stroke(Stroke::new(1.0, with_alpha(WARN, 50)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            // Right-to-left parent: add the rightmost item first.
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new(t!("복사")).size(10.0).color(WARN))
                            .fill(with_alpha(WARN, 18))
                            .corner_radius(6),
                    )
                    .on_hover_text(t!("페어링 PIN 복사"))
                    .clicked()
                {
                    ui.ctx().copy_text(pin.to_string());
                }
                ui.label(
                    RichText::new(pin)
                        .monospace()
                        .size(18.0)
                        .strong()
                        .color(WARN),
                );
                ui.label(RichText::new("PIN").size(9.5).color(DIM));
                if let Some(s) = secs {
                    ui.label(
                        RichText::new(tf!("{}초 후 갱신", s.ceil() as u32))
                            .size(8.5)
                            .color(FAINT),
                    );
                }
            });
        });

    // Border sweep: one full lap per 30 second PIN window.
    let rect = resp.response.rect.shrink(0.6);
    let corner = 12.0;
    let painter = ui.painter();
    painter.add(egui::Shape::line(
        rounded_rect_path(rect, corner, 0.0, 0.999, 96),
        Stroke::new(1.0, with_alpha(WARN, 38)),
    ));
    if let Some(secs) = secs {
        let window = rust_wifi_transfer::identity::PIN_WINDOW_SECS as f32;
        let frac = ((window - secs) / window).clamp(0.0, 1.0);
        if frac > 0.004 {
            let mut pts = rounded_rect_path(rect, corner, 0.0, frac, 96);
            let tip = pts.last().copied();
            painter.add(egui::Shape::line(
                std::mem::take(&mut pts),
                Stroke::new(1.8, WARN),
            ));
            if let Some(tip) = tip {
                painter.circle_filled(tip, 2.2, with_alpha(WARN, 120));
                painter.circle_filled(tip, 1.0, Color32::WHITE);
            }
        }
    }
}

fn drop_icon(ui: &mut egui::Ui, size: f32, accent: Color32, hovered: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    soft_glow(p, c, size * 0.68, accent, if hovered { 11 } else { 6 });
    p.circle_filled(c, size * 0.44, with_alpha(accent, 16));
    p.circle_stroke(c, size * 0.44, Stroke::new(1.0, with_alpha(accent, 70)));

    let top = c.y - size * 0.27;
    let bottom = c.y + if hovered { size * 0.10 } else { size * 0.06 };
    p.line_segment([pos2(c.x, top), pos2(c.x, bottom)], Stroke::new(3.0, TEXT));
    let head = size * 0.075;
    p.line_segment(
        [pos2(c.x, bottom), pos2(c.x - head, bottom - head)],
        Stroke::new(3.0, TEXT),
    );
    p.line_segment(
        [pos2(c.x, bottom), pos2(c.x + head, bottom - head)],
        Stroke::new(3.0, TEXT),
    );

    let w = size * 0.30;
    let tray_y = c.y + size * 0.21;
    let tray_top = c.y + size * 0.04;
    p.line_segment(
        [pos2(c.x - w, tray_top), pos2(c.x - w, tray_y)],
        Stroke::new(2.5, accent),
    );
    p.line_segment(
        [pos2(c.x - w, tray_y), pos2(c.x + w, tray_y)],
        Stroke::new(2.5, accent),
    );
    p.line_segment(
        [pos2(c.x + w, tray_y), pos2(c.x + w, tray_top)],
        Stroke::new(2.5, accent),
    );
    p.circle_filled(
        pos2(c.x + size * 0.34, c.y - size * 0.26),
        2.0,
        with_alpha(accent, 180),
    );
    p.circle_filled(
        pos2(c.x - size * 0.35, c.y + size * 0.14),
        1.5,
        with_alpha(accent, 140),
    );
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: &str, hint: &str, color: Color32) {
    egui::Frame::NONE
        .fill(with_alpha(CARD, 225))
        .stroke(Stroke::new(1.0, with_alpha(LINE, 170)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 3.0, color);
                ui.label(RichText::new(label).size(9.5).color(DIM));
            });
            ui.add_space(1.0);
            ui.label(RichText::new(value).size(16.5).strong().color(TEXT));
            ui.label(RichText::new(hint).size(9.0).color(FAINT));
        });
}

fn scanning_state(ui: &mut egui::Ui, time: f64) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 112.0), Sense::hover());
    let p = ui.painter();
    let c = pos2(rect.center().x, rect.top() + 38.0);
    let pulse = ((time * 2.2).sin() * 0.5 + 0.5) as f32;
    for i in 0..3 {
        let r = 16.0 + i as f32 * 15.0 + pulse * 5.0;
        p.circle_stroke(
            c,
            r,
            Stroke::new(1.0, with_alpha(ACCENT, 50 - i as u8 * 13)),
        );
    }
    p.circle_filled(c, 4.0, ACCENT);
    p.text(
        pos2(c.x, rect.top() + 84.0),
        Align2::CENTER_CENTER,
        t!("주변 PC를 찾는 중"),
        FontId::proportional(12.5),
        DIM,
    );
    p.text(
        pos2(c.x, rect.top() + 101.0),
        Align2::CENTER_CENTER,
        t!("상대 PC에서 앱을 실행하세요"),
        FontId::proportional(10.0),
        FAINT,
    );
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        identity: Identity,
        cfg: SharedConfig,
        cfg_path: PathBuf,
        events: Receiver<AppEvent>,
        runtime: RuntimeHandle,
        info: RuntimeInfo,
        initial_paths: Vec<PathBuf>,
    ) -> Self {
        install_fonts(&cc.egui_ctx);
        apply_style(&cc.egui_ctx);
        let draft = cfg.read().unwrap_or_else(|e| e.into_inner()).clone();
        i18n::set_language(draft.language);
        Self {
            identity,
            cfg,
            cfg_path,
            events,
            runtime,
            info,
            peers: HashMap::new(),
            connected: HashSet::new(),
            selected_peer: None,
            transfers: Vec::new(),
            send_queue: VecDeque::new(),
            pending: None,
            pin_dialog: None,
            connecting: None,
            after_connect_paths: None,
            path_chooser: if initial_paths.is_empty() {
                None
            } else {
                Some(initial_paths)
            },
            manual_open: false,
            manual_addr: String::new(),
            manual_msg: None,
            settings_open: false,
            draft,
            settings_msg: None,
            sendto_msg: None,
            lab_open: false,
            lab_peer_id: None,
            lab_size_mb: 128,
            lab_noise: true,
            lab_plain: false,
            lab_parallels: [false, false, true, true, false],
            lab_ranges: [false, false, true, false],
            lab_runs: VecDeque::new(),
            lab_current: None,
            lab_results: Vec::new(),
            lab_running: false,
            lab_msg: None,
            lab_show_all: false,
            logs: VecDeque::new(),
        }
    }

    fn push_log(&mut self, level: &str, msg: impl Into<String>) {
        self.logs.push_back((level.to_string(), msg.into()));
        while self.logs.len() > 200 {
            self.logs.pop_front();
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        let mut pump_after = false;
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                AppEvent::PeerUpsert(p) => {
                    if p.id == self.identity.id {
                        continue;
                    }
                    let was_manual = self.peers.get(&p.id).map(|x| x.manual).unwrap_or(false);
                    let p_id = p.id.clone();
                    let p_online = !p.addrs.is_empty();
                    if !p_online {
                        self.connected.remove(&p_id);
                    }
                    self.peers.insert(
                        p_id.clone(),
                        PeerUi {
                            info: self.enrich(p),
                            manual: was_manual,
                        },
                    );
                    if self.selected_peer.is_none() {
                        if let Some(id) = self
                            .peers
                            .values()
                            .find(|p| !p.info.addrs.is_empty())
                            .map(|p| p.info.id.clone())
                        {
                            self.selected_peer = Some(id);
                        }
                    }
                    if self.lab_peer_id.is_none() && p_online {
                        self.lab_peer_id = Some(p_id);
                    }
                }
                AppEvent::PeerRemove(id) => {
                    self.connected.remove(&id);
                    if self.peers.get(&id).map(|p| p.manual).unwrap_or(false) {
                        if let Some(p) = self.peers.get_mut(&id) {
                            p.info.addrs.clear();
                        }
                    } else {
                        self.peers.remove(&id);
                    }
                }
                AppEvent::PinRequired {
                    transfer_id,
                    peer_name,
                } => {
                    let peer_id = self
                        .pending
                        .as_ref()
                        .filter(|p| p.id == transfer_id)
                        .map(|p| p.peer_id.clone());
                    if let Some(peer_id) = peer_id {
                        self.pin_dialog = Some(PinDialog {
                            kind: PinKind::Send,
                            id: transfer_id,
                            peer_id,
                            peer_name,
                            pin: String::new(),
                            error: None,
                        });
                    }
                }
                AppEvent::PinRejected {
                    transfer_id,
                    message,
                } => {
                    if let Some(d) = &mut self.pin_dialog {
                        if d.kind == PinKind::Send && d.id == transfer_id {
                            d.error = Some(message);
                        }
                    }
                }
                AppEvent::PeerConnected { peer_id, peer_name } => {
                    // The other side authenticated with our PIN.
                    self.connected.insert(peer_id);
                    self.push_log("ok", tfn!("{peer_name} 연결됨", peer_name = peer_name));
                }
                AppEvent::ConnectPinRequired {
                    connect_id,
                    peer_name,
                } => {
                    if let Some(c) = &self.connecting {
                        if c.id == connect_id && self.pin_dialog.is_none() {
                            self.pin_dialog = Some(PinDialog {
                                kind: PinKind::Connect,
                                id: connect_id,
                                peer_id: c.peer_id.clone(),
                                peer_name,
                                pin: String::new(),
                                error: None,
                            });
                        }
                    }
                }
                AppEvent::ConnectPinRejected {
                    connect_id,
                    message,
                } => {
                    // Wrong PIN: stop the spinner but keep the dialog for a retry.
                    self.connecting = None;
                    if let Some(d) = &mut self.pin_dialog {
                        if d.kind == PinKind::Connect && d.id == connect_id {
                            d.error = Some(message);
                        }
                    }
                }
                AppEvent::ConnectFinished {
                    connect_id,
                    peer_id,
                    ok,
                    message,
                } => {
                    let matches = self
                        .connecting
                        .as_ref()
                        .map(|c| c.id == connect_id)
                        .unwrap_or(false);
                    if matches {
                        self.connecting = None;
                    }
                    if ok
                        && self
                            .pin_dialog
                            .as_ref()
                            .map(|d| d.kind == PinKind::Connect && d.id == connect_id)
                            .unwrap_or(false)
                    {
                        self.pin_dialog = None;
                    }
                    if ok {
                        self.push_log("ok", message);
                        self.connected.insert(peer_id.clone());
                        self.selected_peer = Some(peer_id.clone());
                        let queued = self
                            .after_connect_paths
                            .as_ref()
                            .filter(|(queued_for, _)| *queued_for == peer_id)
                            .map(|(_, paths)| paths.clone());
                        if let Some(paths) = queued {
                            self.after_connect_paths = None;
                            self.enqueue_send(peer_id, paths, None);
                        }
                    } else {
                        self.push_log("error", tfn!("연결 실패: {message}", message = message));
                        if let Some(d) = &mut self.pin_dialog {
                            if d.kind == PinKind::Connect && d.id == connect_id {
                                d.error = Some(message);
                            }
                        }
                    }
                }
                AppEvent::TransferStarted(info) => {
                    self.connected.insert(info.peer_id.clone());
                    self.pending =
                        self.pending
                            .as_ref()
                            .filter(|p| p.id != info.id)
                            .map(|p| PendingSend {
                                id: p.id,
                                peer_id: p.peer_id.clone(),
                                peer_name: p.peer_name.clone(),
                                paths: p.paths.clone(),
                            });
                    if self
                        .pin_dialog
                        .as_ref()
                        .map(|d| d.kind == PinKind::Send && d.id == info.id)
                        .unwrap_or(false)
                    {
                        self.pin_dialog = None;
                    }
                    self.upsert_started(info);
                }
                AppEvent::TransferProgress {
                    id,
                    bytes_done,
                    files_done,
                    total_bytes,
                    total_files,
                } => {
                    if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
                        let now = Instant::now();
                        let dt = now.duration_since(t.last_time).as_secs_f64();
                        if dt > 0.02 && bytes_done >= t.last_bytes {
                            let inst = (bytes_done - t.last_bytes) as f64 / dt;
                            t.speed = if t.speed <= 0.0 {
                                inst
                            } else {
                                t.speed * 0.7 + inst * 0.3
                            };
                        }
                        t.last_time = now;
                        t.last_bytes = bytes_done;
                        t.bytes_done = bytes_done;
                        t.files_done = files_done;
                        t.total_bytes = total_bytes;
                        t.total_files = total_files;
                    }
                }
                AppEvent::TransferFinished {
                    id,
                    ok,
                    message,
                    target_dir,
                    elapsed_ms,
                } => {
                    if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
                        t.done = true;
                        t.ok = ok;
                        t.message = message.clone();
                        t.target = target_dir.clone();
                        if ok {
                            t.bytes_done = t.total_bytes;
                            t.files_done = t.total_files;
                        }
                        t.elapsed = Some(if elapsed_ms > 0 {
                            Duration::from_millis(elapsed_ms)
                        } else {
                            t.started.elapsed()
                        });
                    } else {
                        self.transfers.push(TransferUi {
                            id,
                            direction: Direction::Send,
                            peer_name: String::new(),
                            total_bytes: 0,
                            total_files: 0,
                            bytes_done: 0,
                            files_done: 0,
                            started: Instant::now(),
                            speed: 0.0,
                            last_bytes: 0,
                            last_time: Instant::now(),
                            done: true,
                            ok,
                            message: message.clone(),
                            target: target_dir,
                            sample: Vec::new(),
                            canceling: false,
                            elapsed: Some(Duration::from_millis(elapsed_ms)),
                        });
                    }
                    if ok {
                        self.push_log("ok", message);
                    } else {
                        self.push_log("error", message);
                    }
                    if self.pending.as_ref().map(|p| p.id == id).unwrap_or(false) {
                        self.pending = None;
                    }
                    if self
                        .pin_dialog
                        .as_ref()
                        .map(|d| d.kind == PinKind::Send && d.id == id)
                        .unwrap_or(false)
                    {
                        self.pin_dialog = None;
                    }
                    pump_after = true;
                }
                AppEvent::PairingResult {
                    peer_name,
                    ok,
                    message,
                } => {
                    let level = if ok { "ok" } else { "error" };
                    self.push_log(level, format!("{peer_name}: {message}"));
                }
                AppEvent::QueuedPaths(paths) => {
                    if !paths.is_empty() {
                        self.push_log(
                            "info",
                            tf!("탐색기 '보내기'에서 {}개 항목을 받았습니다", paths.len()),
                        );
                        // Same routing as drag & drop: the selected/only peer
                        // enqueues, otherwise the chooser opens/merges.
                        self.begin_send(paths);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Informational,
                        ));
                    }
                }
                AppEvent::BenchStarted {
                    bench_id,
                    plain,
                    parallel,
                    range_mb,
                    total_bytes,
                } => {
                    if let Some(c) = &mut self.lab_current {
                        if c.bench_id == bench_id {
                            c.plain = plain;
                            c.parallel = parallel;
                            c.range_mb = range_mb;
                            c.total_bytes = total_bytes;
                            c.started = Instant::now();
                            c.speed = 0.0;
                        }
                    }
                }
                AppEvent::BenchProgress {
                    bench_id,
                    bytes_done,
                    total_bytes,
                } => {
                    if let Some(c) = &mut self.lab_current {
                        if c.bench_id == bench_id {
                            c.bytes_done = bytes_done;
                            if total_bytes > 0 {
                                c.total_bytes = total_bytes;
                            }
                            let secs = c.started.elapsed().as_secs_f64().max(0.001);
                            c.speed = bytes_done as f64 / secs;
                        }
                    }
                }
                AppEvent::BenchFinished {
                    bench_id,
                    ok,
                    message,
                    metrics,
                } => {
                    let matches = self
                        .lab_current
                        .as_ref()
                        .map(|c| c.bench_id == bench_id)
                        .unwrap_or(false);
                    if matches {
                        let current = self.lab_current.take().unwrap();
                        let result = if let Some(m) = metrics {
                            LabResultUi {
                                plain: m.plain,
                                parallel: m.parallel,
                                range_mb: m.range_mb,
                                elapsed_ms: m.elapsed_ms,
                                throughput_bps: m.throughput_bps,
                                ok,
                                message,
                            }
                        } else {
                            LabResultUi {
                                plain: current.plain,
                                parallel: current.parallel,
                                range_mb: current.range_mb,
                                elapsed_ms: current.started.elapsed().as_millis() as u64,
                                throughput_bps: current.speed,
                                ok: false,
                                message,
                            }
                        };
                        self.lab_results.push(result);
                        self.start_next_lab();
                    }
                }
                AppEvent::Log { level, message } => self.push_log(&level, message),
                AppEvent::Pin(_) => {}
            }
        }
        if pump_after {
            self.pump_queue();
        }
        ctx.request_repaint_after(Duration::from_millis(120));
    }

    fn enrich(&self, mut p: PeerInfo) -> PeerInfo {
        let c = self.cfg.read().unwrap_or_else(|e| e.into_inner());
        if let Some(paired) = c.find_paired_by_id(&p.id) {
            p.paired = true;
            p.pk_hex = Some(paired.public_key.clone());
            if let Ok(pk) = hex::decode(&paired.public_key) {
                p.fingerprint = Some(util::fingerprint(&pk));
            }
        }
        p
    }

    fn upsert_started(&mut self, info: rust_wifi_transfer::events::TransferInfo) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == info.id) {
            t.total_bytes = info.total_bytes;
            t.total_files = info.total_files;
            t.sample = info.sample;
            return;
        }
        self.transfers.push(TransferUi {
            id: info.id,
            direction: info.direction,
            peer_name: info.peer_name,
            total_bytes: info.total_bytes,
            total_files: info.total_files,
            bytes_done: 0,
            files_done: 0,
            started: Instant::now(),
            speed: 0.0,
            last_bytes: 0,
            last_time: Instant::now(),
            done: false,
            ok: false,
            message: String::new(),
            target: None,
            sample: info.sample,
            canceling: false,
            elapsed: None,
        });
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        self.push_log("info", tf!("{}개 항목을 끌어다 놓았습니다", dropped.len()));
        self.begin_send(dropped);
    }

    fn peer_online(&self, id: &str) -> bool {
        self.peers
            .get(id)
            .map(|p| !p.info.addrs.is_empty())
            .unwrap_or(false)
    }

    /// A connection is established by a PIN-authenticated connect and lasts
    /// for this app run only.
    fn peer_connected(&self, id: &str) -> bool {
        self.peer_online(id) && self.connected.contains(id)
    }

    fn connecting_peer(&self, id: &str) -> bool {
        self.connecting
            .as_ref()
            .map(|c| c.peer_id == id)
            .unwrap_or(false)
    }

    fn begin_send(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        // If the peer chooser is already open, append instead of replacing it.
        if let Some(existing) = &mut self.path_chooser {
            for p in paths {
                if !existing.contains(&p) {
                    existing.push(p);
                }
            }
            return;
        }
        let online: Vec<String> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.info.addrs.is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        if let Some(id) = self.selected_peer.clone() {
            if online.contains(&id) {
                if self.peer_connected(&id) {
                    self.enqueue_send(id, paths, None);
                } else {
                    self.connect_then_send(id, paths);
                }
                return;
            }
        }
        if online.len() == 1 {
            let id = online[0].clone();
            self.selected_peer = Some(id.clone());
            if self.peer_connected(&id) {
                self.enqueue_send(id, paths, None);
            } else {
                self.connect_then_send(id, paths);
            }
            return;
        }
        self.path_chooser = Some(paths);
        if online.is_empty() {
            self.push_log(
                "warn",
                t!("검색된 PC가 없습니다. 아래 'IP로 연결'로 상대 PC를 추가하세요."),
            );
        }
    }

    /// Files dropped on an unpaired (not yet connected) peer: pair first, then send.
    fn connect_then_send(&mut self, peer_id: String, paths: Vec<PathBuf>) {
        match &mut self.after_connect_paths {
            Some((queued_for, existing)) if *queued_for == peer_id => {
                for p in paths {
                    if !existing.contains(&p) {
                        existing.push(p);
                    }
                }
            }
            _ => self.after_connect_paths = Some((peer_id.clone(), paths)),
        }
        self.begin_connect(&peer_id);
    }

    /// Start the PIN flow for a discovered but not yet connected peer.
    fn begin_connect(&mut self, peer_id: &str) {
        if self.connecting.is_some() || self.pin_dialog.is_some() {
            self.push_log("warn", t!("이미 연결을 진행 중입니다"));
            return;
        }
        let Some(peer) = self.peers.get(peer_id) else {
            self.push_log("error", t!("선택한 PC를 찾을 수 없습니다"));
            return;
        };
        if peer.info.addrs.is_empty() {
            self.push_log("warn", t!("상대 PC가 오프라인입니다"));
            return;
        }
        let id = util::random_u64();
        let peer_name = peer.info.name.clone();
        self.pin_dialog = Some(PinDialog {
            kind: PinKind::Connect,
            id,
            peer_id: peer_id.to_string(),
            peer_name,
            pin: String::new(),
            error: None,
        });
    }

    fn start_connect(&mut self, peer_id: String, pin: Option<String>) {
        let Some(peer) = self.peers.get(&peer_id).map(|p| p.info.clone()) else {
            self.push_log("error", t!("선택한 PC를 찾을 수 없습니다"));
            return;
        };
        if peer.addrs.is_empty() {
            self.push_log("error", t!("상대 PC가 오프라인입니다"));
            return;
        }
        let pk = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .find_paired_by_id(&peer_id)
            .map(|p| p.public_key.clone())
            .or_else(|| peer.pk_hex.clone());
        let connect_id = match self.connecting.as_ref() {
            Some(c) if c.peer_id == peer_id => c.id,
            _ => self
                .pin_dialog
                .as_ref()
                .filter(|d| d.kind == PinKind::Connect && d.peer_id == peer_id)
                .map(|d| d.id)
                .unwrap_or_else(util::random_u64),
        };
        self.connecting = Some(Connecting {
            id: connect_id,
            peer_id: peer_id.clone(),
        });
        let sent = self.runtime.send(Command::Connect {
            addrs: peer.addrs.clone(),
            peer_id,
            peer_pk: pk,
            pin,
            connect_id,
        });
        if sent {
            self.push_log("info", tf!("{} 연결 중…", peer.name));
        } else {
            self.connecting = None;
            self.push_log("error", t!("네트워크 런타임이 종료되었습니다"));
        }
    }

    fn enqueue_send(&mut self, peer_id: String, paths: Vec<PathBuf>, pin: Option<String>) {
        if paths.is_empty() {
            return;
        }
        if !self.peer_connected(&peer_id) {
            self.connect_then_send(peer_id, paths);
            return;
        }
        let peer_name = self
            .peers
            .get(&peer_id)
            .map(|p| p.info.name.clone())
            .unwrap_or_else(|| peer_id.clone());
        self.send_queue.push_back(QueuedSend {
            peer_id,
            peer_name: peer_name.clone(),
            paths,
            pin,
        });
        self.push_log(
            "info",
            tfn!("{peer_name} 전송 대기열에 추가", peer_name = peer_name),
        );
        self.pump_queue();
    }

    /// Start the next queued job when no transfer is in flight/pending.
    fn pump_queue(&mut self) {
        if self.pending.is_some() || self.pin_dialog.is_some() {
            return;
        }
        if self.transfers.iter().any(|t| !t.done) {
            return;
        }
        loop {
            let Some(job) = self.send_queue.pop_front() else {
                return;
            };
            let online = self
                .peers
                .get(&job.peer_id)
                .map(|p| !p.info.addrs.is_empty())
                .unwrap_or(false);
            if !online {
                self.push_log(
                    "warn",
                    tf!("{}가 오프라인이라 대기열에서 제외했습니다", job.peer_name),
                );
                continue;
            }
            if !self.peer_connected(&job.peer_id) {
                self.push_log(
                    "warn",
                    tf!("{}가 연결되지 않아 대기열에서 제외했습니다", job.peer_name),
                );
                continue;
            }
            let id = util::random_u64();
            if self.start_send_with_id(id, job.peer_id, job.paths, job.pin) {
                return;
            }
            // Start failed (peer disappeared etc.); try the next item.
        }
    }

    fn start_send_with_id(
        &mut self,
        transfer_id: u64,
        peer_id: String,
        paths: Vec<PathBuf>,
        pin: Option<String>,
    ) -> bool {
        let peer = match self.peers.get(&peer_id) {
            Some(p) => p.info.clone(),
            None => {
                self.push_log("error", t!("선택한 PC를 찾을 수 없습니다"));
                return false;
            }
        };
        if peer.addrs.is_empty() {
            self.push_log("error", t!("상대 PC 주소가 없습니다. 다시 검색해 주세요"));
            return false;
        }
        let (pk, plain) = {
            let c = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                c.find_paired_by_id(&peer_id)
                    .map(|p| p.public_key.clone())
                    .or_else(|| peer.pk_hex.clone()),
                c.transport_plain,
            )
        };
        self.pending = Some(PendingSend {
            id: transfer_id,
            peer_id: peer_id.clone(),
            peer_name: peer.name.clone(),
            paths: paths.clone(),
        });
        let ok = self.runtime.send(Command::Send {
            addrs: peer.addrs.clone(),
            peer_id,
            peer_pk: pk,
            paths,
            pin,
            transfer_id,
            plain,
        });
        if ok {
            self.push_log("info", tf!("{}에 연결 중…", peer.name));
            true
        } else {
            self.pending = None;
            self.push_log("error", t!("네트워크 런타임이 종료되었습니다"));
            false
        }
    }

    fn pick_files_and_begin(&mut self) {
        if let Some(files) = rfd::FileDialog::new()
            .set_title(t!("전송할 파일 선택"))
            .pick_files()
        {
            if !files.is_empty() {
                self.begin_send(files);
            }
        }
    }

    fn pick_folder_and_begin(&mut self) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title(t!("전송할 폴더 선택"))
            .pick_folder()
        {
            self.begin_send(vec![dir]);
        }
    }

    fn compact_drop_bar(
        &mut self,
        ui: &mut egui::Ui,
        hovered: bool,
        selected: Option<&PeerInfo>,
        selected_connected: bool,
        pulse: f32,
    ) {
        let stroke = if hovered {
            with_alpha(ACCENT, (150.0 + pulse * 90.0) as u8)
        } else {
            with_alpha(LINE, 180)
        };
        egui::Frame::NONE
            .fill(with_alpha(if hovered { CARD_HI } else { CARD }, 235))
            .stroke(Stroke::new(if hovered { 1.5 } else { 1.0 }, stroke))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    drop_icon(ui, 38.0, if hovered { CYAN } else { ACCENT }, hovered);
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(if hovered {
                                t!("놓으면 바로 전송됩니다")
                            } else {
                                t!("파일을 끌어다 놓으세요")
                            })
                            .size(13.5)
                            .strong()
                            .color(if hovered {
                                ACCENT
                            } else {
                                TEXT
                            }),
                        );
                        match selected {
                            Some(p) if !p.addrs.is_empty() && selected_connected => {
                                ui.label(
                                    RichText::new(tf!("받는 PC · {}", p.name))
                                        .size(9.5)
                                        .color(ACCENT),
                                );
                            }
                            Some(p) if !p.addrs.is_empty() => {
                                ui.label(
                                    RichText::new(tf!("{} · 연결 필요 (PIN 1회)", p.name))
                                        .size(9.5)
                                        .color(WARN),
                                );
                            }
                            _ => {
                                ui.label(
                                    RichText::new(t!("받는 PC를 선택하세요"))
                                        .size(9.5)
                                        .color(WARN),
                                );
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t!("폴더 선택")).size(10.5).color(TEXT),
                                )
                                .fill(with_alpha(CARD_HI, 230))
                                .stroke(Stroke::new(1.0, with_alpha(LINE, 190)))
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            self.pick_folder_and_begin();
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t!("파일 선택"))
                                        .size(10.5)
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(ACCENT)
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            self.pick_files_and_begin();
                        }
                        if let Some(p) = &self.pending {
                            ui.add_space(4.0);
                            ui.add(egui::Spinner::new().size(13.0).color(ACCENT));
                            ui.label(
                                RichText::new(tf!("{} 준비 중", p.peer_name))
                                    .size(9.0)
                                    .color(ACCENT),
                            );
                        }
                    });
                });
            });
    }

    fn open_lab(&mut self) {
        self.lab_open = true;
        self.lab_msg = None;
        let valid = self
            .lab_peer_id
            .as_ref()
            .and_then(|id| self.peers.get(id))
            .map(|p| !p.info.addrs.is_empty())
            .unwrap_or(false);
        if !valid {
            self.lab_peer_id = self
                .selected_peer
                .clone()
                .filter(|id| {
                    self.peers
                        .get(id)
                        .map(|p| !p.info.addrs.is_empty())
                        .unwrap_or(false)
                })
                .or_else(|| {
                    self.peers
                        .values()
                        .find(|p| !p.info.addrs.is_empty())
                        .map(|p| p.info.id.clone())
                });
        }
    }

    fn start_lab(&mut self) {
        if self.lab_running {
            return;
        }
        let peer_id = match self.lab_peer_id.clone() {
            Some(id) => id,
            None => {
                self.lab_msg = Some(t!("측정할 PC를 선택하세요").into());
                return;
            }
        };
        let online = self
            .peers
            .get(&peer_id)
            .map(|p| !p.info.addrs.is_empty())
            .unwrap_or(false);
        if !online {
            self.lab_msg = Some(t!("선택한 PC가 오프라인입니다").into());
            return;
        }
        if !self.peer_connected(&peer_id) {
            self.lab_msg = Some(t!("먼저 주변 PC 목록에서 이 PC를 PIN으로 연결하세요.").into());
            return;
        }
        let busy = self.pending.is_some()
            || self.transfers.iter().any(|t| !t.done)
            || !self.send_queue.is_empty();
        if busy {
            self.lab_msg = Some(t!("전송 또는 대기열이 끝난 뒤 측정할 수 있습니다").into());
            return;
        }
        let mut parallels = Vec::new();
        for (i, value) in [1u16, 2, 4, 8, 16].into_iter().enumerate() {
            if self.lab_parallels[i] {
                parallels.push(value);
            }
        }
        let mut ranges = Vec::new();
        for (i, value) in [1u32, 4, 8, 16].into_iter().enumerate() {
            if self.lab_ranges[i] {
                ranges.push(value);
            }
        }
        let mut modes = Vec::new();
        if self.lab_noise {
            modes.push(false);
        }
        if self.lab_plain {
            modes.push(true);
        }
        if modes.is_empty() || parallels.is_empty() || ranges.is_empty() {
            self.lab_msg = Some(t!("방식·연결 수·범위를 하나 이상 선택하세요").into());
            return;
        }
        let runs = modes.len() * parallels.len() * ranges.len();
        if runs > 40 {
            self.lab_msg = Some(t!("한 번에 최대 40개 조합까지 측정할 수 있습니다").into());
            return;
        }
        let mut jobs = VecDeque::new();
        for plain in modes {
            for &parallel in &parallels {
                for &range_mb in &ranges {
                    jobs.push_back(LabJob {
                        bench_id: util::random_u64(),
                        plain,
                        parallel,
                        range_mb,
                    });
                }
            }
        }
        self.lab_runs = jobs;
        self.lab_results.clear();
        self.lab_running = true;
        self.lab_current = None;
        self.lab_msg = None;
        self.start_next_lab();
    }

    fn start_next_lab(&mut self) {
        if !self.lab_running {
            return;
        }
        let bytes = self.lab_size_mb.max(1) * 1024 * 1024;
        loop {
            let Some(job) = self.lab_runs.pop_front() else {
                self.lab_running = false;
                self.lab_current = None;
                self.lab_msg = Some(t!("측정 완료").into());
                return;
            };
            let Some(peer_id) = self.lab_peer_id.clone() else {
                self.lab_running = false;
                self.lab_msg = Some(t!("측정할 PC가 없습니다").into());
                return;
            };
            let peer = match self.peers.get(&peer_id) {
                Some(p) if !p.info.addrs.is_empty() => p.info.clone(),
                _ => {
                    self.lab_results.push(LabResultUi {
                        plain: job.plain,
                        parallel: job.parallel,
                        range_mb: job.range_mb,
                        elapsed_ms: 0,
                        throughput_bps: 0.0,
                        ok: false,
                        message: t!("상대 PC가 오프라인입니다").into(),
                    });
                    continue;
                }
            };
            let pk = self
                .cfg
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .find_paired_by_id(&peer_id)
                .map(|p| p.public_key.clone())
                .or_else(|| peer.pk_hex.clone());
            self.lab_current = Some(LabCurrent {
                bench_id: job.bench_id,
                plain: job.plain,
                parallel: job.parallel,
                range_mb: job.range_mb,
                bytes_done: 0,
                total_bytes: bytes,
                started: Instant::now(),
                speed: 0.0,
            });
            let sent = self.runtime.send(Command::Benchmark {
                addrs: peer.addrs.clone(),
                peer_id,
                peer_pk: pk,
                plain: job.plain,
                bytes,
                parallel: job.parallel,
                range_mb: job.range_mb,
                bench_id: job.bench_id,
            });
            if sent {
                return;
            }
            self.lab_current = None;
            self.lab_results.push(LabResultUi {
                plain: job.plain,
                parallel: job.parallel,
                range_mb: job.range_mb,
                elapsed_ms: 0,
                throughput_bps: 0.0,
                ok: false,
                message: t!("네트워크 런타임이 종료되었습니다").into(),
            });
        }
    }

    fn cancel_lab(&mut self) {
        if let Some(c) = &self.lab_current {
            self.runtime.send(Command::Cancel(c.bench_id));
        }
        self.lab_runs.clear();
        self.lab_running = false;
        self.lab_current = None;
        self.lab_msg = Some(t!("측정을 취소했습니다").into());
    }

    fn apply_lab_result(&mut self, index: usize) {
        let Some(r) = self.lab_results.get(index) else {
            return;
        };
        if !r.ok {
            return;
        }
        let (plain, parallel, range_mb) = (r.plain, r.parallel, r.range_mb);
        {
            let mut c = self.cfg.write().unwrap_or_else(|e| e.into_inner());
            c.transport_plain = plain;
            c.parallel_conns = parallel;
            c.range_mb = range_mb;
            if let Err(e) = c.save(&self.cfg_path) {
                self.lab_msg = Some(format!("설정 저장 실패: {e:#}"));
            }
        }
        self.draft.transport_plain = plain;
        self.draft.parallel_conns = parallel;
        self.draft.range_mb = range_mb;
        self.lab_msg = Some(tf!(
            "적용: {} · {} 연결 · {} MiB",
            if plain { "TCP plain" } else { "TCP+Noise" },
            parallel,
            range_mb
        ));
        self.push_log("ok", t!("벤치마크 결과를 전송 설정에 적용했습니다"));
    }

    fn lab_view(&mut self, ui: &mut egui::Ui) {
        let mut back = false;
        let mut do_start = false;
        let mut do_cancel = false;
        let mut apply_index: Option<usize> = None;
        let mut apply_fastest = false;
        let peers: Vec<PeerInfo> = self
            .peers
            .values()
            .filter(|p| !p.info.addrs.is_empty())
            .map(|p| p.info.clone())
            .collect();
        let valid_lab_peer = self
            .lab_peer_id
            .as_ref()
            .map(|id| peers.iter().any(|p| &p.id == id))
            .unwrap_or(false);
        if !valid_lab_peer {
            self.lab_peer_id = peers.first().map(|p| p.id.clone());
        }
        let busy = self.pending.is_some()
            || self.transfers.iter().any(|t| !t.done)
            || !self.send_queue.is_empty();
        let selected_name = self
            .lab_peer_id
            .as_ref()
            .and_then(|id| peers.iter().find(|p| &p.id == id))
            .map(|p| format!("{} ({})", p.name, p.arch))
            .unwrap_or_else(|| t!("PC 선택").into());
        let connected = self
            .lab_peer_id
            .as_ref()
            .map(|id| self.peer_connected(id))
            .unwrap_or(false);
        let can_run = !self.lab_running
            && !busy
            && connected
            && (self.lab_noise || self.lab_plain)
            && self.lab_parallels.iter().any(|v| *v)
            && self.lab_ranges.iter().any(|v| *v);

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new(t!("← 전송으로")).size(10.5).color(DIM))
                        .fill(with_alpha(CARD, 180))
                        .stroke(Stroke::new(1.0, with_alpha(LINE, 160)))
                        .corner_radius(8),
                )
                .clicked()
            {
                back = true;
            }
            ui.add_space(4.0);
            ui.label(RichText::new(t!("전송 랩")).size(20.0).strong().color(TEXT));
            ui.label(
                RichText::new(t!(
                    "상대 PC와 실제 전송 경로를 측정합니다 · 파일은 저장되지 않습니다"
                ))
                .size(10.0)
                .color(DIM),
            );
        });
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("대상 PC")).size(11.0).color(DIM));
            egui::ComboBox::from_id_salt("lab_peer")
                .selected_text(selected_name)
                .width(260.0)
                .show_ui(ui, |ui| {
                    for p in &peers {
                        ui.selectable_value(
                            &mut self.lab_peer_id,
                            Some(p.id.clone()),
                            format!("{} ({})", p.name, p.arch),
                        );
                    }
                });
            if !connected {
                ui.label(
                    RichText::new(t!("먼저 PC를 PIN으로 연결하세요"))
                        .size(10.0)
                        .color(WARN),
                );
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("테스트 크기")).size(11.0).color(DIM));
            egui::ComboBox::from_id_salt("lab_size")
                .selected_text(format!("{} MB", self.lab_size_mb))
                .show_ui(ui, |ui| {
                    for mb in [64u64, 128, 256, 512] {
                        ui.selectable_value(&mut self.lab_size_mb, mb, format!("{mb} MB"));
                    }
                });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("방식")).size(11.0).color(DIM));
            ui.checkbox(&mut self.lab_noise, "TCP + Noise");
            ui.checkbox(&mut self.lab_plain, t!("TCP plain (실험)"));
        });
        if self.lab_plain {
            ui.label(
                RichText::new(t!(
                    "평문 측정은 상대 PC 설정의 '평문 데이터 허용'이 켜져 있어야 합니다."
                ))
                .size(9.5)
                .color(WARN),
            );
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("연결 수")).size(11.0).color(DIM));
            for (i, label) in ["1", "2", "4", "8", "16"].iter().enumerate() {
                ui.checkbox(&mut self.lab_parallels[i], *label);
            }
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("범위")).size(11.0).color(DIM));
            for (i, label) in ["1 MiB", "4 MiB", "8 MiB", "16 MiB"].iter().enumerate() {
                ui.checkbox(&mut self.lab_ranges[i], *label);
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    can_run,
                    egui::Button::new(
                        RichText::new(t!("측정 시작"))
                            .size(11.5)
                            .strong()
                            .color(if can_run { Color32::WHITE } else { DIM }),
                    )
                    .fill(if can_run { ACCENT } else { CARD_HI })
                    .corner_radius(8),
                )
                .clicked()
            {
                do_start = true;
            }
            if self.lab_running && ui.button(t!("취소")).clicked() {
                do_cancel = true;
            }
            if busy {
                ui.label(
                    RichText::new(t!("전송/대기열 완료 후 측정 가능"))
                        .size(9.5)
                        .color(WARN),
                );
            }
        });
        if let Some(msg) = &self.lab_msg {
            ui.label(RichText::new(msg).size(10.0).color(WARN));
        }
        if let Some(c) = &self.lab_current {
            ui.add_space(6.0);
            let frac = if c.total_bytes > 0 {
                (c.bytes_done as f32 / c.total_bytes as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(ui.available_width())
                    .fill(if c.plain { WARN } else { ACCENT })
                    .corner_radius(5)
                    .text(tf!(
                        "{} · {} 연결 · {} MiB",
                        if c.plain { "TCP plain" } else { "TCP+Noise" },
                        c.parallel,
                        c.range_mb
                    )),
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} / {}",
                        util::fmt_bytes(c.bytes_done),
                        util::fmt_bytes(c.total_bytes)
                    ))
                    .size(9.5)
                    .color(DIM),
                );
                ui.label(
                    RichText::new(util::fmt_speed(c.speed))
                        .size(9.5)
                        .color(ACCENT),
                );
            });
        }
        if !self.lab_results.is_empty() {
            ui.add_space(8.0);
            let mut show_all = self.lab_show_all;
            let mut order: Vec<(usize, &LabResultUi)> =
                self.lab_results.iter().enumerate().collect();
            order.sort_by(|a, b| {
                b.1.throughput_bps
                    .partial_cmp(&a.1.throughput_bps)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let limit = if show_all {
                order.len()
            } else {
                order.len().min(6)
            };
            egui::Frame::NONE
                .fill(with_alpha(CARD, 170))
                .stroke(Stroke::new(1.0, with_alpha(LINE, 140)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t!("결과")).size(10.0).strong().color(DIM));
                        ui.label(
                            RichText::new(tf!(
                                "{}개{}",
                                self.lab_results.len(),
                                if !show_all && self.lab_results.len() > 6 {
                                    t!(" · 상위 6개")
                                } else {
                                    ""
                                }
                            ))
                            .size(9.0)
                            .color(FAINT),
                        );
                        if self.lab_results.len() > 6 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .small_button(if show_all {
                                        t!("상위만")
                                    } else {
                                        t!("전체 보기")
                                    })
                                    .clicked()
                                {
                                    show_all = !show_all;
                                }
                            });
                        }
                    });
                    let max_h = if show_all { 240.0 } else { 210.0 };
                    egui::ScrollArea::vertical()
                        .id_salt("lab_results_scroll")
                        .max_height(max_h)
                        .show(ui, |ui| {
                            egui::Grid::new("lab_results")
                                .num_columns(6)
                                .striped(true)
                                .spacing([10.0, 4.0])
                                .show(ui, |ui| {
                                    ui.label(RichText::new(t!("방식")).size(9.0).color(DIM));
                                    ui.label(RichText::new(t!("연결")).size(9.0).color(DIM));
                                    ui.label(RichText::new(t!("범위")).size(9.0).color(DIM));
                                    ui.label(RichText::new(t!("처리량")).size(9.0).color(DIM));
                                    ui.label(RichText::new(t!("시간")).size(9.0).color(DIM));
                                    ui.label("");
                                    ui.end_row();
                                    for &(i, r) in order.iter().take(limit) {
                                        let color = if !r.ok {
                                            ERR
                                        } else if r.plain {
                                            WARN
                                        } else {
                                            OK
                                        };
                                        ui.label(
                                            RichText::new(if r.plain {
                                                "TCP plain"
                                            } else {
                                                "TCP+Noise"
                                            })
                                            .size(9.5)
                                            .color(color),
                                        );
                                        ui.label(
                                            RichText::new(r.parallel.to_string())
                                                .size(9.5)
                                                .color(TEXT),
                                        );
                                        ui.label(
                                            RichText::new(format!("{} MiB", r.range_mb))
                                                .size(9.5)
                                                .color(TEXT),
                                        );
                                        if r.ok {
                                            ui.label(
                                                RichText::new(util::fmt_speed(r.throughput_bps))
                                                    .size(9.5)
                                                    .color(ACCENT),
                                            );
                                        } else {
                                            ui.label(
                                                RichText::new(t!("실패")).size(9.5).color(ERR),
                                            )
                                            .on_hover_text(&r.message);
                                        }
                                        let time = if r.elapsed_ms < 1000 {
                                            format!("{} ms", r.elapsed_ms)
                                        } else {
                                            util::fmt_eta(r.elapsed_ms as f64 / 1000.0)
                                        };
                                        ui.label(RichText::new(time).size(9.5).color(DIM));
                                        if r.ok {
                                            if ui.small_button(t!("적용")).clicked() {
                                                apply_index = Some(i);
                                            }
                                        } else {
                                            ui.label("");
                                        }
                                        ui.end_row();
                                    }
                                });
                        });
                });
            self.lab_show_all = show_all;
            if ui.button(t!("가장 빠른 안전 설정 적용")).clicked() {
                apply_fastest = true;
            }
        }

        if do_start {
            self.start_lab();
        }
        if do_cancel {
            self.cancel_lab();
        }
        if let Some(i) = apply_index {
            self.apply_lab_result(i);
        }
        if apply_fastest {
            let best = self
                .lab_results
                .iter()
                .enumerate()
                .filter(|(_, r)| r.ok && !r.plain)
                .max_by(|a, b| {
                    a.1.throughput_bps
                        .partial_cmp(&b.1.throughput_bps)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i);
            if let Some(i) = best {
                self.apply_lab_result(i);
            } else {
                self.lab_msg = Some(t!("적용할 안전한 측정 결과가 없습니다").into());
            }
        }
        if back {
            self.lab_open = false;
        }
    }

    fn apply_action(&mut self, action: Action) {
        match action {
            Action::Cancel(id) => {
                self.runtime.send(Command::Cancel(id));
                if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
                    t.canceling = true;
                }
            }
            Action::Open(path) => {
                let _ = open::that(path);
            }
            Action::Probe(addr) => {
                self.manual_msg = None;
                self.runtime.send(Command::Probe { addr });
            }
            Action::RetryPin(id, pin) => {
                if let Some(p) = self.pending.take() {
                    if p.id == id {
                        if !self.start_send_with_id(id, p.peer_id, p.paths, Some(pin)) {
                            self.pump_queue();
                        }
                        return;
                    }
                    self.pending = Some(p);
                }
            }
            Action::Restart => {
                self.runtime.send(Command::Restart);
            }
            Action::Noop => {}
        }
    }

    // ------------------------------------------------------------------ UI

    fn header(&mut self, ui: &mut egui::Ui) {
        let (my_name, _download_dir, plain_mode) = {
            let c = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                c.device_name.clone(),
                c.download_dir.clone(),
                c.transport_plain,
            )
        };
        let addr = *self.info.addr.read().unwrap_or_else(|e| e.into_inner());
        let pin = self
            .info
            .pin
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let pin_secs = *self.info.pin_secs.read().unwrap_or_else(|e| e.into_inner());
        let err = self
            .info
            .error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        ui.horizontal(|ui| {
            brand_mark(ui, 46.0);
            ui.add_space(5.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Rust WiFi").size(23.0).strong().color(TEXT));
                    ui.label(RichText::new("Transfer").size(23.0).strong().color(ACCENT));
                    ui.add_space(3.0);
                    pill(
                        ui,
                        if plain_mode {
                            t!("평문 실험")
                        } else {
                            t!("암호화 P2P")
                        },
                        if plain_mode { WARN } else { OK },
                    );
                });
                ui.add_space(1.0);
                ui.label(
                    RichText::new(tf!(
                        "{}  ·  {}  ·  지문 {}",
                        my_name,
                        util::arch_label(),
                        self.identity.fingerprint()
                    ))
                    .size(11.0)
                    .color(DIM),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new(t!("설정")).size(12.0).color(TEXT))
                            .fill(with_alpha(CARD, 210))
                            .stroke(Stroke::new(1.0, with_alpha(LINE, 190)))
                            .corner_radius(10),
                    )
                    .on_hover_text(t!("설정"))
                    .clicked()
                {
                    self.draft = self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone();
                    self.settings_msg = None;
                    self.settings_open = true;
                }

                ui.add_space(8.0);
                if let Some(pin) = &pin {
                    pin_chip(ui, pin, pin_secs);
                    // Keep the border sweep animating while the PIN is shown.
                    ui.ctx().request_repaint_after(Duration::from_millis(70));
                    ui.add_space(8.0);
                }
                let (status_text, status_color) = if pin.is_some() {
                    (tf!("수신 중  :{}", addr.map(|a| a.port()).unwrap_or(0)), OK)
                } else if err.is_some() {
                    (t!("수신 오류").to_string(), ERR)
                } else {
                    (t!("수신 시작 중…").to_string(), WARN)
                };
                status_pill(ui, &status_text, status_color);
                if let Some(e) = err {
                    ui.label(RichText::new(t!("오류")).size(11.0).color(ERR))
                        .on_hover_text(e);
                }
            });
        });
    }

    fn devices(&mut self, ui: &mut egui::Ui) {
        let (my_name, download_dir, port) = {
            let c = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (
                c.device_name.clone(),
                c.download_dir.clone(),
                self.info
                    .addr
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .map(|a| a.port()),
            )
        };
        let fingerprint = self.identity.fingerprint();
        let paired_ids: std::collections::HashSet<String> = self
            .cfg
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .paired
            .iter()
            .map(|p| p.id.clone())
            .collect();
        let peers: Vec<(PeerInfo, bool)> = self
            .peers
            .values()
            .map(|p| (p.info.clone(), p.manual))
            .collect();
        let connected_ids: HashSet<String> = self.connected.clone();
        let connected_count = peers
            .iter()
            .filter(|(p, _)| !p.addrs.is_empty() && connected_ids.contains(&p.id))
            .count();
        let time = ui.input(|i| i.time);
        let mut action: Option<Action> = None;
        let mut clicked: Option<String> = None;
        let mut connect: Option<String> = None;

        egui::ScrollArea::vertical()
            .id_salt("sidebar")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Own PC
                egui::Frame::NONE
                    .fill(with_alpha(CARD, 230))
                    .stroke(Stroke::new(1.0, with_alpha(LINE, 170)))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(13))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            avatar(ui, &self.identity.id, &my_name, 36.0, true);
                            ui.add_space(2.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&my_name).size(14.5).strong().color(TEXT),
                                    );
                                    pill(ui, t!("이 PC"), ACCENT);
                                });
                                ui.label(
                                    RichText::new(tf!("{}  ·  수신 포트 {}", util::arch_label(), port.map(|p| p.to_string()).unwrap_or_else(|| "—".into())))
                                    .size(10.0)
                                    .color(DIM),
                                );
                            });
                        });
                        ui.add_space(7.0);
                        egui::Frame::NONE
                            .fill(with_alpha(CARD_LO, 170))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(9, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(t!("받기 폴더")).size(9.5).color(DIM));
                                    let shown = download_dir
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_else(|| download_dir.display().to_string());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(shown).size(10.5).color(TEXT),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(download_dir.display().to_string());
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(t!("열기")).size(9.5).color(ACCENT),
                                                )
                                                .fill(with_alpha(ACCENT, 20))
                                                .corner_radius(6),
                                            )
                                            .clicked()
                                        {
                                            action = Some(Action::Open(download_dir.clone()));
                                        }
                                    });
                                });
                            });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tfn!("지문 {fingerprint}", fingerprint = fingerprint))
                                .size(9.0)
                                .color(FAINT),
                        );
                    });

                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t!("주변 PC")).size(13.0).strong().color(TEXT));
                    let (dot, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        3.0,
                        if peers.is_empty() { WARN } else { OK },
                    );
                    ui.label(
                        RichText::new(tf!("{}대", peers.len()))
                            .size(10.0)
                            .color(DIM),
                    );
                    if connected_count > 0 {
                        ui.label(
                            RichText::new(tfn!("· 연결 {connected_count}", connected_count = connected_count))
                                .size(9.5)
                                .color(OK),
                        );
                    }
                });
                ui.add_space(8.0);

                if peers.is_empty() {
                    scanning_state(ui, time);
                } else {
                    let mut sorted = peers.clone();
                    sorted.sort_by(|a, b| {
                        let ap = a.0.paired || paired_ids.contains(&a.0.id);
                        let bp = b.0.paired || paired_ids.contains(&b.0.id);
                        bp.cmp(&ap)
                            .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
                    });
                    for (info, manual) in sorted {
                        let online = !info.addrs.is_empty();
                        let selected = self.selected_peer.as_deref() == Some(info.id.as_str());
                        let connected = online && connected_ids.contains(&info.id);
                        let is_connecting = self.connecting_peer(&info.id);
                        let pin_waiting = self
                            .pin_dialog
                            .as_ref()
                            .map(|d| d.kind == PinKind::Connect && d.peer_id == info.id)
                            .unwrap_or(false);
                        let mut connect_rect: Option<Rect> = None;
                        let fill = if selected { CARD_HI } else { CARD };
                        let shadow = if selected {
                            egui::Shadow {
                                offset: [0, 5],
                                blur: 18,
                                spread: 0,
                                color: with_alpha(ACCENT, 34),
                            }
                        } else {
                            egui::Shadow::NONE
                        };
                        let resp = egui::Frame::NONE
                            .fill(with_alpha(fill, 235))
                            .stroke(Stroke::new(
                                if selected { 1.4 } else { 1.0 },
                                if selected {
                                    with_alpha(ACCENT, 190)
                                } else {
                                    with_alpha(LINE, 160)
                                },
                            ))
                            .corner_radius(CornerRadius::same(14))
                            .shadow(shadow)
                            .inner_margin(Margin::same(11))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    avatar(ui, &info.id, &info.name, 35.0, online);
                                    ui.add_space(2.0);
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&info.name)
                                                    .size(13.5)
                                                    .strong()
                                                    .color(if online { TEXT } else { DIM }),
                                            );
                                            ui.label(
                                                RichText::new(&info.arch).size(9.0).color(DIM),
                                            );
                                            if manual {
                                                pill(ui, t!("수동"), FAINT);
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            let (dot, _) = ui.allocate_exact_size(
                                                vec2(6.0, 6.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                dot.center(),
                                                2.5,
                                                if online { OK } else { FAINT },
                                            );
                                            let addr = info
                                                .addrs
                                                .first()
                                                .map(|a| a.to_string())
                                                .unwrap_or_else(|| t!("오프라인").into());
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(addr).size(9.8).color(DIM),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let (label, color) = if !online {
                                            (t!("● 오프라인"), FAINT)
                                        } else if is_connecting {
                                            (t!("● 연결 중"), ACCENT)
                                        } else if pin_waiting {
                                            (t!("● PIN 입력"), ACCENT)
                                        } else if connected {
                                            (
                                                if selected {
                                                    t!("● 선택 · 연결됨")
                                                } else {
                                                    t!("● 연결됨")
                                                },
                                                OK,
                                            )
                                        } else {
                                            (
                                                if selected {
                                                    t!("● 선택 · 미연결")
                                                } else {
                                                    t!("● 미연결")
                                                },
                                                WARN,
                                            )
                                        };
                                        ui.label(
                                            RichText::new(label).size(9.0).strong().color(color),
                                        );
                                        if is_connecting {
                                            ui.add(egui::Spinner::new().size(11.0).color(ACCENT));
                                        } else if online && !connected && !pin_waiting {
                                            // Painted chip: the whole card is clickable, so the
                                            // click target is resolved by pointer position below.
                                            let (rect, chip) = ui.allocate_exact_size(
                                                vec2(46.0, 21.0),
                                                Sense::hover(),
                                            );
                                            connect_rect = Some(rect);
                                            let chip_fill = if chip.hovered() {
                                                Color32::from_rgb(110, 180, 255)
                                            } else {
                                                ACCENT
                                            };
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(6),
                                                chip_fill,
                                            );
                                            ui.painter().text(
                                                rect.center(),
                                                Align2::CENTER_CENTER,
                                                t!("연결"),
                                                FontId::proportional(10.5),
                                                Color32::WHITE,
                                            );
                                            if chip.hovered() {
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                                chip.on_hover_text(
                                                    t!("PIN을 한 번만 입력하면 이후에는 자동으로 연결됩니다"),
                                                );
                                            }
                                        }
                                    });
                                });
                                if let Some(fp) = &info.fingerprint {
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new(tfn!("지문 {fp}", fp = fp)).size(8.8).color(FAINT),
                                    );
                                }
                            });
                        let response = resp.response.interact(Sense::click());
                        if response.hovered() && !selected {
                            ui.painter().rect_stroke(
                                response.rect,
                                CornerRadius::same(14),
                                Stroke::new(1.0, with_alpha(ACCENT, 100)),
                                StrokeKind::Inside,
                            );
                        }
                        if response.clicked() {
                            match (response.interact_pointer_pos(), connect_rect) {
                                (Some(p), Some(r)) if r.contains(p) => {
                                    connect = Some(info.id.clone())
                                }
                                _ => clicked = Some(info.id.clone()),
                            }
                        }
                        ui.add_space(7.0);
                    }
                }

                ui.add_space(12.0);
                // Manual IP
                egui::Frame::NONE
                    .fill(with_alpha(CARD, 210))
                    .stroke(Stroke::new(1.0, with_alpha(LINE, 150)))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(11))
                    .show(ui, |ui| {
                        if !self.manual_open {
                            let resp = ui.add(
                                egui::Button::new(
                                    RichText::new(t!("＋  IP로 직접 연결")).size(11.5).color(DIM),
                                )
                                .frame(false)
                                .min_size(vec2(ui.available_width(), 24.0)),
                            );
                            if resp.clicked() {
                                self.manual_open = true;
                                self.manual_addr.clear();
                                self.manual_msg = None;
                            }
                        } else {
                            ui.horizontal(|ui| {
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.manual_addr)
                                        .hint_text("192.168.0.10")
                                        .desired_width(ui.available_width() - 104.0),
                                );
                                let submitted = resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(t!("연결")).size(10.5).color(Color32::WHITE),
                                        )
                                        .fill(ACCENT)
                                        .corner_radius(7),
                                    )
                                    .clicked()
                                    || submitted
                                {
                                    action = Some(self.parse_manual());
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(t!("취소")).size(10.5).color(DIM),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .corner_radius(7),
                                    )
                                    .clicked()
                                {
                                    self.manual_open = false;
                                }
                            });
                            ui.label(
                                RichText::new(t!("예: 192.168.0.20 (기본 포트 사용)"))
                                    .size(9.0)
                                    .color(FAINT),
                            );
                        }
                        if let Some(msg) = &self.manual_msg {
                            ui.label(RichText::new(msg).size(10.0).color(ERR));
                        }
                    });

                ui.add_space(10.0);
                if cfg!(windows) {
                    self.sendto_card(ui);
                    ui.add_space(8.0);
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(t!("전송 랩 · 방식 벤치마크"))
                                .size(10.5)
                                .color(ACCENT),
                        )
                        .fill(with_alpha(ACCENT, 14))
                        .stroke(Stroke::new(1.0, with_alpha(ACCENT, 60)))
                        .corner_radius(9)
                        .min_size(vec2(ui.available_width(), 30.0)),
                    )
                    .on_hover_text(t!("TCP+Noise / TCP plain 전송 속도를 상대 PC와 측정합니다"))
                    .clicked()
                {
                    self.open_lab();
                }
                ui.add_space(10.0);
                ui.label(
                    RichText::new(t!("파일/폴더를 창에 끌어다 놓으면 선택한 PC로 바로 전송합니다."))
                        .size(9.5)
                        .color(FAINT),
                );
                ui.add_space(10.0);
                egui::Frame::NONE
                    .fill(with_alpha(CARD_LO, 170))
                    .stroke(Stroke::new(1.0, with_alpha(LINE, 120)))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(11))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            pill(ui, "TIP", ACCENT);
                            ui.label(RichText::new(t!("빠른 연결")).size(10.0).color(DIM));
                        });
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(t!("· 같은 네트워크에서 자동 검색"))
                                .size(9.0)
                                .color(FAINT),
                        );
                        ui.label(
                            RichText::new(t!("· 안 되면 IP로 직접 연결"))
                                .size(9.0)
                                .color(FAINT),
                        );
                        ui.label(
                            RichText::new(t!("· '보내기' 메뉴는 필요할 때만 추가"))
                                .size(9.0)
                                .color(FAINT),
                        );
                    });
            });

        if let Some(id) = connect {
            self.selected_peer = Some(id.clone());
            self.begin_connect(&id);
        } else if let Some(id) = clicked {
            self.selected_peer = Some(id);
        }
        if let Some(a) = action {
            self.apply_action(a);
        }
    }

    fn sendto_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::NONE
            .fill(with_alpha(CARD, 210))
            .stroke(Stroke::new(1.0, with_alpha(LINE, 150)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(11))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(t!("탐색기 '보내기'"))
                                .size(11.5)
                                .strong()
                                .color(TEXT),
                        );
                        ui.label(
                            RichText::new(t!("파일 우클릭 → 보내기"))
                                .size(9.0)
                                .color(FAINT),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let installed = rust_wifi_transfer::sendto::is_installed();
                        let (label, fill, color) = if installed {
                            (t!("제거"), with_alpha(CARD_HI, 200), TEXT)
                        } else {
                            (t!("추가"), ACCENT, Color32::WHITE)
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(label).size(10.5).color(color),
                                )
                                .fill(fill)
                                .corner_radius(7),
                            )
                            .on_hover_text(
                                t!("파일/폴더 우클릭 → 보내기 → Rust WiFi Transfer (Windows 11은 '추가 옵션 보기')"),
                            )
                            .clicked()
                        {
                            let result = if installed {
                                rust_wifi_transfer::sendto::remove()
                            } else {
                                rust_wifi_transfer::sendto::install().map(|_| ())
                            };
                            match result {
                                Ok(()) => {
                                    let msg = if installed {
                                        t!("'보내기' 메뉴에서 제거했습니다").to_string()
                                    } else {
                                        t!("'보내기' 메뉴에 추가했습니다. 전송 후 '제거'로 정리할 수 있습니다.")
                                            .to_string()
                                    };
                                    self.push_log("ok", &msg);
                                    self.sendto_msg = Some((true, msg));
                                }
                                Err(e) => {
                                    let msg = format!("'보내기' 메뉴 설정 실패: {e:#}");
                                    self.push_log("error", &msg);
                                    self.sendto_msg = Some((false, msg));
                                }
                            }
                        }
                    });
                });
                let installed = rust_wifi_transfer::sendto::is_installed();
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                    ui.painter().circle_filled(
                        dot.center(),
                        2.5,
                        if installed { OK } else { FAINT },
                    );
                    ui.label(
                        RichText::new(if installed { t!("등록됨") } else { t!("미등록") })
                            .size(9.0)
                            .color(if installed { OK } else { FAINT }),
                    );
                    if let Some((ok, msg)) = &self.sendto_msg {
                        ui.label(
                            RichText::new(msg)
                                .size(8.8)
                                .color(if *ok { OK } else { ERR }),
                        );
                    }
                });
            });
    }

    fn parse_manual(&mut self) -> Action {
        let raw = self.manual_addr.trim().to_string();
        if raw.is_empty() {
            self.manual_msg = Some(t!("IP를 입력하세요").into());
            return Action::Noop;
        }
        let port = self.cfg.read().unwrap_or_else(|e| e.into_inner()).port;
        let addr = if raw.contains(':') && raw.parse::<std::net::SocketAddr>().is_ok() {
            raw.parse().unwrap()
        } else {
            match format!("{raw}:{port}").parse() {
                Ok(a) => a,
                Err(_) => {
                    self.manual_msg = Some(t!("주소 형식이 올바르지 않습니다").into());
                    return Action::Noop;
                }
            }
        };
        Action::Probe(addr)
    }

    fn transfers(&mut self, ui: &mut egui::Ui) {
        let mut action: Option<Action> = None;
        let mut queue_remove: Option<usize> = None;
        let mut queue_clear = false;
        let hovered = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let time = ui.input(|i| i.time);
        let pulse = ((time * 2.6).sin() * 0.5 + 0.5) as f32;
        let (parallel, download_dir) = {
            let c = self.cfg.read().unwrap_or_else(|e| e.into_inner());
            (c.parallel_conns, c.download_dir.clone())
        };
        let selected = self
            .selected_peer
            .as_ref()
            .and_then(|id| self.peers.get(id))
            .map(|p| p.info.clone());
        let selected_connected = self
            .selected_peer
            .as_ref()
            .map(|id| self.peer_connected(id))
            .unwrap_or(false);
        let active = self.transfers.iter().filter(|t| !t.done).count();
        let done = self.transfers.iter().filter(|t| t.done && t.ok).count();
        let total_speed: f64 = self
            .transfers
            .iter()
            .filter(|t| !t.done)
            .map(|t| t.speed)
            .sum();
        let queue_len = self.send_queue.len();
        let active_hint = if queue_len > 0 {
            tfn!("현재 전송 · 대기 {queue_len}", queue_len = queue_len)
        } else {
            t!("현재 전송").to_string()
        };
        let download_name = download_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| download_dir.display().to_string());

        egui::ScrollArea::vertical()
            .id_salt("main_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ---------------- Drop zone ----------------
                let compact = !self.transfers.is_empty();
                if compact {
                    self.compact_drop_bar(
                        ui,
                        hovered,
                        selected.as_ref(),
                        selected_connected,
                        pulse,
                    );
                } else {
                    let hero_stroke = if hovered {
                        with_alpha(ACCENT, (150.0 + pulse * 90.0) as u8)
                    } else {
                        with_alpha(LINE, 180)
                    };
                    let hero_shadow = egui::Shadow {
                        offset: [0, 10],
                        blur: if hovered { 34 } else { 26 },
                        spread: 0,
                        color: with_alpha(
                            if hovered { ACCENT } else { Color32::BLACK },
                            if hovered { 55 } else { 80 },
                        ),
                    };
                    egui::Frame::NONE
                        .fill(with_alpha(if hovered { CARD_HI } else { CARD }, 238))
                        .stroke(Stroke::new(if hovered { 1.6 } else { 1.0 }, hero_stroke))
                        .corner_radius(CornerRadius::same(20))
                        .shadow(hero_shadow)
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.vertical_centered(|ui| {
                                drop_icon(ui, 64.0, if hovered { CYAN } else { ACCENT }, hovered);
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(if hovered {
                                        t!("놓으면 바로 전송됩니다")
                                    } else {
                                        t!("파일을 끌어다 놓으세요")
                                    })
                                    .size(21.0)
                                    .strong()
                                    .color(if hovered {
                                        ACCENT
                                    } else {
                                        TEXT
                                    }),
                                );
                                ui.add_space(2.0);
                                match &selected {
                                    Some(p) if !p.addrs.is_empty() && selected_connected => {
                                        egui::Frame::NONE
                                            .fill(with_alpha(ACCENT, 14))
                                            .stroke(Stroke::new(1.0, with_alpha(ACCENT, 45)))
                                            .corner_radius(CornerRadius::same(20))
                                            .inner_margin(Margin::symmetric(9, 4))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    avatar(ui, &p.id, &p.name, 17.0, true);
                                                    ui.label(
                                                        RichText::new(tf!("받는 PC · {}", p.name))
                                                        .size(11.0)
                                                        .color(ACCENT),
                                                    );
                                                });
                                            });
                                    }
                                    Some(p) if !p.addrs.is_empty() => {
                                        ui.label(
                                            RichText::new(tf!("{} · 파일을 놓으면 PIN을 한 번 입력하고 연결합니다", p.name))
                                            .size(11.0)
                                            .color(WARN),
                                        );
                                    }
                                    _ => {
                                        ui.label(
                                            RichText::new(t!("왼쪽에서 받는 PC를 먼저 선택하세요"))
                                                .size(11.5)
                                                .color(WARN),
                                        );
                                    }
                                }
                                ui.add_space(7.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(t!("파일 선택"))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(ACCENT)
                                            .corner_radius(10)
                                            .min_size(vec2(118.0, 34.0)),
                                        )
                                        .clicked()
                                    {
                                        self.pick_files_and_begin();
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(t!("폴더 선택")).size(12.0).color(TEXT),
                                            )
                                            .fill(with_alpha(CARD_HI, 235))
                                            .stroke(Stroke::new(1.0, with_alpha(LINE, 200)))
                                            .corner_radius(10)
                                            .min_size(vec2(118.0, 34.0)),
                                        )
                                        .clicked()
                                    {
                                        self.pick_folder_and_begin();
                                    }
                                });
                                ui.add_space(4.0);
                                if let Some(p) = &self.pending {
                                    ui.horizontal(|ui| {
                                        ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                                        ui.label(
                                            RichText::new(tf!("준비 중 · {} · {}개 항목", p.peer_name, p.paths.len()))
                                            .size(10.5)
                                            .color(ACCENT),
                                        );
                                    });
                                } else {
                                    ui.horizontal(|ui| {
                                        pill(ui, t!("Noise 암호화"), OK);
                                        pill(ui, tfn!("{parallel}개 병렬 연결", parallel = parallel), ACCENT);
                                        pill(ui, t!("실시간 스트리밍"), ACCENT_2);
                                    });
                                }
                            });
                        });
                }
                ui.add_space(14.0);

                // ---------------- Stats ----------------
                ui.columns(3, |cols| {
                    stat_card(
                        &mut cols[0],
                        t!("진행 중"),
                        &active.to_string(),
                        &active_hint,
                        ACCENT,
                    );
                    stat_card(
                        &mut cols[1],
                        t!("현재 속도"),
                        &util::fmt_speed(total_speed),
                        t!("송수신 합계"),
                        CYAN,
                    );
                    stat_card(&mut cols[2], t!("완료"), &done.to_string(), t!("이번 세션"), OK);
                });
                if !self.send_queue.is_empty() {
                    ui.add_space(12.0);
                    egui::Frame::NONE
                        .fill(with_alpha(WARN, 6))
                        .stroke(Stroke::new(1.0, with_alpha(WARN, 55)))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(11))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (dot, _) =
                                    ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                                ui.painter().circle_filled(dot.center(), 3.0, WARN);
                                ui.label(
                                    RichText::new(t!("전송 대기열")).size(11.0).strong().color(WARN),
                                );
                                pill(ui, tf!("{}건", self.send_queue.len()), WARN);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(t!("모두 비우기")).size(9.0).color(DIM),
                                            )
                                            .fill(Color32::TRANSPARENT)
                                            .stroke(Stroke::new(1.0, with_alpha(LINE, 130)))
                                            .corner_radius(6),
                                        )
                                        .clicked()
                                    {
                                        queue_clear = true;
                                    }
                                });
                            });
                            ui.add_space(3.0);
                            egui::ScrollArea::vertical()
                                .id_salt("send_queue")
                                .max_height(116.0)
                                .show(ui, |ui| {
                                    for (i, job) in self.send_queue.iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!("{:02}", i + 1))
                                                    .monospace()
                                                    .size(8.5)
                                                    .color(FAINT),
                                            );
                                            avatar(ui, &job.peer_id, &job.peer_name, 21.0, false);
                                            ui.vertical(|ui| {
                                                ui.label(
                                                    RichText::new(&job.peer_name)
                                                        .size(10.0)
                                                        .color(TEXT),
                                                );
                                                ui.label(
                                                    RichText::new(tf!("{}개 항목", job.paths.len()))
                                                    .size(8.5)
                                                    .color(FAINT),
                                                );
                                            });
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(t!("취소"))
                                                                    .size(8.5)
                                                                    .color(DIM),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::new(
                                                                1.0,
                                                                with_alpha(LINE, 130),
                                                            ))
                                                            .corner_radius(5),
                                                        )
                                                        .clicked()
                                                    {
                                                        queue_remove = Some(i);
                                                    }
                                                },
                                            );
                                        });
                                        ui.add_space(3.0);
                                    }
                                });
                        });
                    if let Some(i) = queue_remove {
                        if i < self.send_queue.len() {
                            self.send_queue.remove(i);
                        }
                    }
                    if queue_clear {
                        self.send_queue.clear();
                    }
                }
                ui.add_space(14.0);

                // ---------------- Transfer list ----------------
                ui.horizontal(|ui| {
                    ui.label(RichText::new(t!("전송")).size(15.0).strong().color(TEXT));
                    if !self.send_queue.is_empty() {
                        pill(ui, tf!("대기 {}", self.send_queue.len()), WARN);
                    }
                    if active > 0 {
                        ui.add(egui::Spinner::new().size(13.0).color(ACCENT));
                        ui.label(
                            RichText::new(tfn!("{active}개 진행 중", active = active))
                                .size(10.0)
                                .color(ACCENT),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t!("받기 폴더 열기")).size(10.0).color(DIM),
                                )
                                .fill(with_alpha(CARD, 180))
                                .stroke(Stroke::new(1.0, with_alpha(LINE, 150)))
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            action = Some(Action::Open(download_dir.clone()));
                        }
                        ui.label(RichText::new(download_name).size(9.0).color(FAINT));
                    });
                });
                ui.add_space(8.0);

                if self.transfers.is_empty() {
                    egui::Frame::NONE
                        .fill(with_alpha(CARD, 150))
                        .stroke(Stroke::new(1.0, with_alpha(LINE, 140)))
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(Margin::same(20))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                drop_icon(ui, 50.0, with_alpha(ACCENT, 170), false);
                                ui.label(
                                    RichText::new(t!("아직 전송 기록이 없습니다"))
                                        .size(13.5)
                                        .color(TEXT),
                                );
                                ui.label(
                                    RichText::new(
                                        t!("파일을 끌어다 놓거나 탐색기에서 '보내기'를 사용하세요"),
                                    )
                                    .size(10.0)
                                    .color(DIM),
                                );
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    pill(ui, t!("드래그 앤 드롭"), ACCENT);
                                    pill(ui, t!("탐색기 보내기"), ACCENT_2);
                                });
                            });
                        });
                } else {
                    for t in self.transfers.iter().rev() {
                        Self::transfer_card(ui, t, &mut action);
                        ui.add_space(8.0);
                    }
                }

                ui.add_space(10.0);
                egui::Frame::NONE
                    .fill(with_alpha(CARD, 130))
                    .stroke(Stroke::new(1.0, with_alpha(LINE, 110)))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.collapsing(
                            RichText::new(tf!("최근 로그  ·  {}", self.logs.len()))
                                .size(10.5)
                                .color(DIM),
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("logs")
                                    .max_height(120.0)
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        for (level, msg) in &self.logs {
                                            let color = match level.as_str() {
                                                "error" => ERR,
                                                "warn" => WARN,
                                                "ok" => OK,
                                                _ => DIM,
                                            };
                                            ui.label(RichText::new(msg).size(10.0).color(color));
                                        }
                                    });
                            },
                        );
                    });
            });

        if let Some(a) = action {
            self.apply_action(a);
        }
    }

    fn transfer_card(ui: &mut egui::Ui, t: &TransferUi, action: &mut Option<Action>) {
        let color = if t.done {
            if t.ok {
                OK
            } else {
                ERR
            }
        } else {
            match t.direction {
                Direction::Send => ACCENT,
                Direction::Receive => OK,
            }
        };
        let skipped = t.done && t.ok && t.total_bytes == 0 && t.total_files == 0;
        let fill = if t.done && !t.ok {
            with_alpha(ERR, 10)
        } else if t.done {
            with_alpha(OK, 8)
        } else {
            with_alpha(CARD, 225)
        };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(
                1.0,
                if t.done && !t.ok {
                    with_alpha(ERR, 90)
                } else {
                    with_alpha(LINE, 160)
                },
            ))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(13))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let dir_text = match t.direction {
                        Direction::Send => t!("보냄"),
                        Direction::Receive => t!("받음"),
                    };
                    egui::Frame::NONE
                        .fill(with_alpha(color, 18))
                        .stroke(Stroke::new(1.0, with_alpha(color, 50)))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(7, 3))
                        .show(ui, |ui| {
                            ui.label(RichText::new(dir_text).size(9.5).strong().color(color));
                        });
                    avatar(ui, &t.peer_name, &t.peer_name, 30.0, false);
                    ui.add_space(2.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&t.peer_name).size(13.0).strong().color(TEXT));
                            if t.done {
                                pill(ui, if t.ok { t!("완료") } else { t!("실패") }, color);
                            }
                        });
                        if !t.sample.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(t.sample.join("  ·  ")).size(9.5).color(FAINT),
                                )
                                .truncate(),
                            );
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if t.done {
                            if t.direction == Direction::Receive {
                                if let Some(target) = &t.target {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(t!("폴더 열기")).size(9.5).color(DIM),
                                            )
                                            .fill(with_alpha(CARD, 180))
                                            .stroke(Stroke::new(1.0, with_alpha(LINE, 150)))
                                            .corner_radius(7),
                                        )
                                        .clicked()
                                    {
                                        *action = Some(Action::Open(target.clone()));
                                    }
                                }
                            }
                        } else if !t.canceling
                            && ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(t!("취소")).size(9.5).color(DIM),
                                    )
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::new(1.0, with_alpha(LINE, 150)))
                                    .corner_radius(7),
                                )
                                .clicked()
                        {
                            *action = Some(Action::Cancel(t.id));
                        }
                    });
                });
                ui.add_space(8.0);
                if skipped {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t!("✓ 이미 최신 상태라 건너뛰었습니다"))
                                .size(10.5)
                                .color(OK),
                        );
                        ui.label(
                            RichText::new(format!(
                                "· {}",
                                util::fmt_eta(
                                    t.elapsed
                                        .unwrap_or_else(|| t.started.elapsed())
                                        .as_secs_f64()
                                )
                            ))
                            .size(9.5)
                            .color(FAINT),
                        );
                    });
                } else {
                    let frac = if t.total_bytes > 0 {
                        (t.bytes_done as f32 / t.total_bytes as f32).clamp(0.0, 1.0)
                    } else if t.done && t.ok {
                        1.0
                    } else {
                        0.0
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} / {}",
                                util::fmt_bytes(t.bytes_done),
                                util::fmt_bytes(t.total_bytes)
                            ))
                            .size(10.0)
                            .color(DIM),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.0}%", frac * 100.0))
                                    .size(10.5)
                                    .strong()
                                    .color(color),
                            );
                        });
                    });
                    ui.add_space(2.0);
                    let bar = egui::ProgressBar::new(frac)
                        .desired_width(ui.available_width())
                        .animate(!t.done)
                        .fill(color)
                        .corner_radius(5);
                    ui.add(bar);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if t.done {
                            ui.label(RichText::new(&t.message).size(10.0).color(if t.ok {
                                OK
                            } else {
                                ERR
                            }));
                            ui.label(
                                RichText::new(format!(
                                    "· {}",
                                    util::fmt_eta(
                                        t.elapsed
                                            .unwrap_or_else(|| t.started.elapsed())
                                            .as_secs_f64()
                                    )
                                ))
                                .size(9.5)
                                .color(FAINT),
                            );
                        } else if t.bytes_done == 0 {
                            ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                            ui.label(RichText::new(t!("연결 중…")).size(10.0).color(ACCENT));
                        } else {
                            ui.label(
                                RichText::new(tf!("속도 {}", util::fmt_speed(t.speed)))
                                    .size(10.0)
                                    .color(ACCENT),
                            );
                            let remain = if t.speed > 1000.0 {
                                (t.total_bytes.saturating_sub(t.bytes_done)) as f64 / t.speed
                            } else {
                                f64::NAN
                            };
                            ui.label(
                                RichText::new(tf!("· 남은 시간 {}", util::fmt_eta(remain)))
                                    .size(9.5)
                                    .color(DIM),
                            );
                            ui.label(
                                RichText::new(tf!("· {} / {} 파일", t.files_done, t.total_files))
                                    .size(9.5)
                                    .color(FAINT),
                            );
                            if t.canceling {
                                ui.label(RichText::new(t!("· 취소 중…")).size(9.5).color(WARN));
                            }
                        }
                    });
                }
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        // Peer chooser for dropped files.
        if let Some(paths) = self.path_chooser.clone() {
            let mut chosen: Option<String> = None;
            let mut cancel = false;
            egui::Window::new(t!("어느 PC로 보낼까요?"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(tf!("{}개 항목을 전송합니다", paths.len()))
                            .size(12.5)
                            .color(DIM),
                    );
                    ui.add_space(6.0);
                    let peers: Vec<PeerUi> = self
                        .peers
                        .values()
                        .filter(|p| !p.info.addrs.is_empty())
                        .map(|p| PeerUi {
                            info: p.info.clone(),
                            manual: p.manual,
                        })
                        .collect();
                    if peers.is_empty() {
                        ui.label(
                            RichText::new(t!(
                                "온라인 PC가 없습니다. 왼쪽에서 'IP로 연결'을 사용하세요."
                            ))
                            .color(WARN),
                        );
                    }
                    for p in peers {
                        let connected = self.peer_connected(&p.info.id);
                        let label = if connected {
                            format!("{}  ({})", p.info.name, p.info.arch)
                        } else {
                            tf!("{}  ({}) · PIN 필요", p.info.name, p.info.arch)
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label).size(13.0))
                                    .min_size(egui::vec2(260.0, 34.0)),
                            )
                            .clicked()
                        {
                            chosen = Some(p.info.id.clone());
                        }
                    }
                    ui.add_space(6.0);
                    if ui.button(t!("취소")).clicked() {
                        cancel = true;
                    }
                });
            if let Some(id) = chosen {
                self.selected_peer = Some(id.clone());
                self.path_chooser = None;
                self.enqueue_send(id, paths, None);
            } else if cancel {
                self.path_chooser = None;
            }
        }

        // PIN dialog for the first connection (pairing).
        if let Some(mut dialog) = self.pin_dialog.take() {
            let mut submit = false;
            let mut cancel = false;
            let busy = self.connecting_peer(&dialog.peer_id);
            egui::Window::new(t!("페어링 PIN"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(tf!("{}의 화면에 표시된 6자리 PIN을 입력하세요.", dialog.peer_name))
                        .size(12.5)
                        .color(DIM),
                    );
                    ui.label(
                        RichText::new(
                            t!("PIN은 연결할 때마다 필요합니다. 한 번 연결하면 앱을 켜 둔 동안 유지됩니다."),
                        )
                        .size(9.5)
                        .color(FAINT),
                    );
                    ui.add_space(8.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut dialog.pin)
                            .hint_text("123456")
                            .font(FontId::monospace(24.0))
                            .desired_width(180.0)
                            .char_limit(6),
                    );
                    if !resp.has_focus() && !busy && dialog.error.is_none() {
                        resp.request_focus();
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                    if let Some(err) = &dialog.error {
                        ui.label(RichText::new(err).size(12.0).color(ERR));
                    }
                    if busy {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(13.0).color(ACCENT));
                            ui.label(RichText::new(t!("연결하는 중…")).size(10.5).color(ACCENT));
                        });
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let can_submit = !busy && dialog.pin.len() >= 4;
                        if ui
                            .add_enabled(can_submit, egui::Button::new(t!("연결")))
                            .clicked()
                        {
                            submit = true;
                        }
                        if ui.button(t!("취소")).clicked() {
                            cancel = true;
                        }
                    });
                });
            if submit && !busy && dialog.pin.len() >= 4 {
                match dialog.kind {
                    PinKind::Send => {
                        self.pin_dialog = Some(dialog.clone());
                        self.apply_action(Action::RetryPin(dialog.id, dialog.pin.clone()));
                    }
                    PinKind::Connect => {
                        self.pin_dialog = Some(dialog.clone());
                        self.start_connect(dialog.peer_id.clone(), Some(dialog.pin.clone()));
                    }
                }
            } else if cancel {
                if dialog.kind == PinKind::Send {
                    self.pending = None;
                    self.pump_queue();
                } else {
                    // Keep the in-flight attempt so it can clean up; just drop queued files.
                    self.after_connect_paths = None;
                    self.push_log("info", t!("연결을 취소했습니다"));
                }
            } else {
                self.pin_dialog = Some(dialog);
            }
        }

        // Settings.
        if self.settings_open {
            let mut open = true;
            let mut apply = false;
            let mut restart = false;
            let mut remove_pk: Option<String> = None;
            let paired_list = self
                .cfg
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .paired
                .clone();
            egui::Window::new(t!("설정"))
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(520.0)
                .show(ctx, |ui| {
                    egui::Grid::new("settings_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label(t!("이 PC 이름"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.draft.device_name)
                                    .desired_width(300.0),
                            );
                            ui.end_row();

                            ui.label(t!("받기 폴더"));
                            ui.horizontal(|ui| {
                                let mut dir = self.draft.download_dir.display().to_string();
                                if ui
                                    .add(egui::TextEdit::singleline(&mut dir).desired_width(220.0))
                                    .changed()
                                {
                                    self.draft.download_dir = PathBuf::from(dir);
                                }
                                if ui.button(t!("찾아보기")).clicked() {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .set_directory(&self.draft.download_dir)
                                        .pick_folder()
                                    {
                                        self.draft.download_dir = p;
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label(t!("언어"));
                            ui.horizontal(|ui| {
                                for lang in Language::all() {
                                    ui.radio_value(&mut self.draft.language, lang, lang.label());
                                }
                            });
                            ui.end_row();

                            ui.label(t!("수신 포트"));
                            ui.add(
                                egui::DragValue::new(&mut self.draft.port)
                                    .range(1024..=65535)
                                    .speed(1.0),
                            );
                            ui.end_row();

                            ui.label(t!("동시 연결 수"));
                            ui.add(
                                egui::DragValue::new(&mut self.draft.parallel_conns)
                                    .range(1..=32)
                                    .speed(1.0),
                            );
                            ui.end_row();

                            ui.label(t!("작업 범위 (MiB)"));
                            ui.add(
                                egui::DragValue::new(&mut self.draft.range_mb)
                                    .range(1..=64)
                                    .speed(1.0),
                            );
                            ui.end_row();

                            ui.label(t!("이름 충돌"));
                            egui::ComboBox::from_id_salt("collision")
                                .selected_text(self.draft.collision.label())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.draft.collision,
                                        CollisionPolicy::Rename,
                                        CollisionPolicy::Rename.label(),
                                    );
                                    ui.selectable_value(
                                        &mut self.draft.collision,
                                        CollisionPolicy::Overwrite,
                                        CollisionPolicy::Overwrite.label(),
                                    );
                                    ui.selectable_value(
                                        &mut self.draft.collision,
                                        CollisionPolicy::Skip,
                                        CollisionPolicy::Skip.label(),
                                    );
                                });
                            ui.end_row();
                        });
                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut self.draft.skip_identical,
                        t!("크기와 수정 시간이 같으면 건너뛰기 (재전송 빠름)"),
                    );
                    ui.checkbox(&mut self.draft.allow_pairing, t!("새 기기 페어링 허용"));
                    ui.checkbox(&mut self.draft.discovery_mdns, t!("mDNS로 기기 검색"));
                    ui.checkbox(
                        &mut self.draft.discovery_udp,
                        t!("UDP 브로드캐스트로 기기 검색"),
                    );

                    ui.add_space(6.0);
                    ui.separator();
                    ui.label(
                        RichText::new(t!("실험 기능"))
                            .size(12.0)
                            .strong()
                            .color(WARN),
                    );
                    ui.checkbox(
                        &mut self.draft.allow_plaintext,
                        t!("다른 PC의 평문 데이터 요청 허용 (수신)"),
                    );
                    ui.checkbox(
                        &mut self.draft.transport_plain,
                        t!("파일 데이터를 평문으로 전송 (발신)"),
                    );
                    ui.label(
                        RichText::new(
                            t!("평문 모드는 인증만 유지하고 파일 내용은 암호화하지 않습니다. 신뢰된 사설 LAN에서만 사용하세요."),
                        )
                        .size(9.0)
                        .color(FAINT),
                    );

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(
                        RichText::new(t!("페어링된 기기"))
                            .size(13.0)
                            .strong()
                            .color(TEXT),
                    );
                    if paired_list.is_empty() {
                        ui.label(RichText::new(t!("없음")).size(11.5).color(DIM));
                    }
                    for p in &paired_list {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{}  ({})", p.name, p.arch))
                                    .size(12.0)
                                    .color(TEXT),
                            );
                            if let Ok(pk) = hex::decode(&p.public_key) {
                                ui.label(
                                    RichText::new(util::fingerprint(&pk)).size(10.5).color(DIM),
                                );
                            }
                            if ui.small_button(t!("삭제")).clicked() {
                                remove_pk = Some(p.public_key.clone());
                            }
                        });
                    }
                    ui.label(
                        RichText::new(t!("삭제한 기기는 다음 연결 시 PIN을 다시 입력해야 합니다."))
                            .size(10.5)
                            .color(DIM),
                    );

                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            t!("포트/이름/검색 설정은 적용 후 수신 서버를 재시작해야 반영됩니다."),
                        )
                        .size(11.0)
                        .color(DIM),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button(t!("적용")).clicked() {
                            apply = true;
                        }
                        if ui.button(t!("서버 재시작")).clicked() {
                            apply = true;
                            restart = true;
                        }
                        if ui.button(t!("방화벽 규칙 추가")).clicked() {
                            match add_firewall_rule() {
                                Ok(()) => {
                                    self.settings_msg =
                                        Some(t!("방화벽 규칙 추가 창을 열었습니다").into())
                                }
                                Err(e) => {
                                    self.settings_msg = Some(tfn!("방화벽 설정 실패: {e}", e = e))
                                }
                            }
                        }
                    });
                    if let Some(msg) = &self.settings_msg {
                        ui.label(RichText::new(msg).size(11.5).color(WARN));
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tf!("설정 파일: {}", self.cfg_path.display()))
                            .size(10.5)
                            .color(DIM),
                    );
                });
            if !open {
                self.settings_open = false;
            }
            if let Some(pk) = remove_pk {
                let mut c = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                c.remove_paired(&pk);
                let _ = c.save(&self.cfg_path);
                self.draft.paired = c.paired.clone();
                self.settings_msg = Some(t!("페어링된 기기를 삭제했습니다").into());
            }
            if apply {
                self.draft.normalize();
                let old = {
                    let mut c = self.cfg.write().unwrap_or_else(|e| e.into_inner());
                    // Keep pairs added while the dialog was open.
                    self.draft.paired = c.paired.clone();
                    let old = (
                        c.port,
                        c.device_name.clone(),
                        c.discovery_mdns,
                        c.discovery_udp,
                    );
                    *c = self.draft.clone();
                    let _ = c.save(&self.cfg_path);
                    old
                };
                let new = (
                    self.draft.port,
                    self.draft.device_name.clone(),
                    self.draft.discovery_mdns,
                    self.draft.discovery_udp,
                );
                let _ = std::fs::create_dir_all(&self.draft.download_dir);
                i18n::set_language(self.draft.language);
                self.settings_msg = Some(t!("설정을 저장했습니다").into());
                if restart || old != new {
                    self.apply_action(Action::Restart);
                }
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.035, 0.048, 0.073, 1.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Also runs while the window is minimized/hidden, so SendTo can wake us.
        self.drain_events(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        paint_background(ui);
        self.drain_events(ui.ctx());
        self.handle_drops(ui.ctx());

        egui::Panel::top("header")
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(with_alpha(Color32::from_rgb(9, 13, 22), 165))
                    .inner_margin(Margin::symmetric(20, 13)),
            )
            .show(ui, |ui| self.header(ui));

        egui::Panel::left("devices")
            .default_size(360.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::NONE
                    .fill(with_alpha(Color32::from_rgb(10, 15, 24), 110))
                    .inner_margin(Margin::symmetric(15, 14)),
            )
            .show(ui, |ui| self.devices(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ui, |ui| {
                if self.lab_open {
                    egui::ScrollArea::vertical()
                        .id_salt("lab_outer")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.lab_view(ui));
                } else {
                    self.transfers(ui);
                }
            });

        self.dialogs(ui.ctx());
    }
}

enum Action {
    Cancel(u64),
    Open(PathBuf),
    Probe(std::net::SocketAddr),
    RetryPin(u64, String),
    Restart,
    Noop,
}

fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\malgun.ttf",
        r"C:\Windows\Fonts\malgunsl.ttf",
        "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    ];
    for path in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "rwifi-kr".to_string(),
            egui::FontData::from_owned(bytes).into(),
        );
        if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
            family.insert(0, "rwifi-kr".to_string());
        }
        if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
            family.insert(0, "rwifi-kr".to_string());
        }
        ctx.set_fonts(fonts);
        return;
    }
}

fn apply_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|style| {
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = Color32::from_rgb(17, 23, 35);
        style.visuals.extreme_bg_color = Color32::from_rgb(9, 12, 19);
        style.visuals.faint_bg_color = CARD_LO;
        style.visuals.window_stroke = Stroke::new(1.0, with_alpha(LINE, 180));
        style.visuals.window_shadow = egui::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: with_alpha(Color32::BLACK, 150),
        };
        style.visuals.popup_shadow = egui::Shadow {
            offset: [0, 8],
            blur: 24,
            spread: 0,
            color: with_alpha(Color32::BLACK, 140),
        };
        style.visuals.widgets.inactive.bg_fill = with_alpha(CARD, 225);
        style.visuals.widgets.inactive.weak_bg_fill = with_alpha(CARD, 190);
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, with_alpha(LINE, 170));
        style.visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
        style.visuals.widgets.hovered.bg_fill = CARD_HI;
        style.visuals.widgets.hovered.weak_bg_fill = with_alpha(CARD_HI, 220);
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, with_alpha(ACCENT, 110));
        style.visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
        style.visuals.widgets.active.bg_fill = CARD_HI;
        style.visuals.widgets.active.weak_bg_fill = CARD_HI;
        style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, with_alpha(ACCENT, 160));
        style.visuals.widgets.active.corner_radius = CornerRadius::same(8);
        style.visuals.selection.bg_fill = with_alpha(ACCENT, 70);
        style.visuals.selection.stroke = Stroke::new(1.0, with_alpha(ACCENT, 180));
        style.visuals.window_corner_radius = CornerRadius::same(14);
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.hyperlink_color = ACCENT;
        style.spacing.item_spacing = egui::vec2(9.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size.y = 28.0;
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(13.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(12.8));
        style
            .text_styles
            .insert(egui::TextStyle::Small, FontId::proportional(10.5));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, FontId::proportional(21.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, FontId::monospace(12.5));
    });
}

pub fn make_icon() -> egui::IconData {
    let w = 64u32;
    let h = 64u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let cx = x as f32 - 32.0;
            let cy = y as f32 - 32.0;
            let r = (cx * cx + cy * cy).sqrt();
            if r < 30.0 {
                // blue gradient, white downward arrow in the middle
                let t = (x + y) as f32 / 128.0;
                rgba[i] = (40.0 + 30.0 * t) as u8;
                rgba[i + 1] = (110.0 + 60.0 * t) as u8;
                rgba[i + 2] = 230.0 as u8;
                rgba[i + 3] = 255;
                let in_arrow = (x as i32 - 32).abs() <= 4 && (14..=38).contains(&(y as i32))
                    || ((y as i32) >= 34
                        && (y as i32) <= 46
                        && (x as i32 - 32).abs() <= (46 - y as i32));
                if in_arrow {
                    rgba[i] = 240;
                    rgba[i + 1] = 246;
                    rgba[i + 2] = 255;
                }
            }
        }
    }
    egui::IconData {
        rgba,
        width: w,
        height: h,
    }
}

#[cfg(windows)]
fn add_firewall_rule() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.display().to_string().replace('\'', "''");
    let script = format!(
        "$exe = '{exe}'; Start-Process -FilePath netsh.exe -Verb RunAs -ArgumentList @('advfirewall','firewall','add','rule','name=RustWiFiTransfer','dir=in','action=allow',\"program=$exe\",'enable=yes','profile=private,domain')"
    );
    std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn add_firewall_rule() -> Result<(), String> {
    Err(t!("방화벽 설정은 Windows에서만 지원합니다").into())
}
