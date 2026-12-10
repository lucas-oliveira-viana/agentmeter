#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::PI;

use agentmeter::engine::Engine;
use agentmeter::engine::Snapshot;
use agentmeter::model::{ProviderId, ProviderStatus, UsageWindow};
use agentmeter::providers;
use agentmeter::util::now_secs;
use windows_numerics::{Matrix3x2, Vector2};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

const PAD: f32 = 6.0;
const H_COLLAPSED: f32 = 34.0;
const BW: f32 = 58.0;
const TIP_W: f32 = 178.0;
const RADIUS: f32 = 16.0;
const GAP: f32 = 0.24;

type Rgb = (f32, f32, f32);

const GRAY: Rgb = (0.557, 0.557, 0.576);
const GREEN: Rgb = (0.188, 0.82, 0.345);
const YELLOW: Rgb = (1.0, 0.839, 0.039);
const ORANGE: Rgb = (1.0, 0.624, 0.039);
const RED: Rgb = (1.0, 0.271, 0.227);

const STOPS: [(f64, Rgb); 8] = [
    (0.0, GREEN),
    (45.0, GREEN),
    (55.0, YELLOW),
    (70.0, YELLOW),
    (80.0, ORANGE),
    (86.0, ORANGE),
    (92.0, RED),
    (100.0, RED),
];

fn usage_rgb(pct: Option<f64>) -> Rgb {
    let Some(p) = pct else { return GRAY };
    let p = p.clamp(0.0, 100.0);
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if p <= b {
            let f = if b > a { ((p - a) / (b - a)) as f32 } else { 0.0 };
            return (ca.0 + (cb.0 - ca.0) * f, ca.1 + (cb.1 - ca.1) * f, ca.2 + (cb.2 - ca.2) * f);
        }
    }
    RED
}
const TIMER_ID: usize = 1;
const ANIM_ID: usize = 2;
const HOVER_SCALE: f32 = 0.12;
const ANIM_STEP: f32 = 0.2;
const HIDE_ID: usize = 3;
const CTL_W: f32 = 44.0;
const CTL_H: f32 = 22.0;
const CTL_R: f32 = 10.0;
const WM_TRAY: u32 = WM_APP + 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const ID_RESTORE: usize = 1001;
const ID_EXIT: usize = 1002;

struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    rt: ID2D1DCRenderTarget,
    w: i32,
    h: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct App {
    engine: Engine,
    surf: Option<Surface>,
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    logos: Vec<(ProviderId, Logo)>,
    last_w: f32,
    colors: RefCell<HashMap<i32, Rgb>>,
    tip: HWND,
    tip_surf: Option<Surface>,
    hover: Option<usize>,
    levels: Vec<f32>,
    scale: f32,
    bar: HWND,
    ctl: HWND,
    ctl_surf: Option<Surface>,
    ctl_hover: Option<usize>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn col(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn fmt_reset(at: Option<u64>) -> Option<String> {
    let at = at?;
    let now = now_secs();
    if at <= now {
        return None;
    }
    let s = at - now;
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    Some(if d > 0 { format!("{d}d {h}h") } else { format!("{h}h {m}m") })
}

fn color_for(app: &App, pct: Option<f64>) -> Rgb {
    let Some(p) = pct else { return GRAY };
    let key = (p * 10.0).round() as i32;
    *app.colors.borrow_mut().entry(key).or_insert_with(|| usage_rgb(Some(key as f64 / 10.0)))
}

fn visible(app: &App) -> Vec<Snapshot> {
    app.engine.snapshots().into_iter().filter(|s| s.status == ProviderStatus::Available).collect()
}

fn width_dip(app: &App) -> f32 {
    visible(app).len().max(1) as f32 * BW + 2.0 * PAD
}

fn height(app: &App) -> i32 {
    (H_COLLAPSED * app.scale) as i32
}

fn apply_size(hwnd: HWND, app: &mut App) {
    let w = (width_dip(app) * app.scale) as i32;
    let h = height(app);
    unsafe {
        let mut r0 = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(hwnd, &mut r0);
        let cx = (r0.left + r0.right) / 2;
        let x = if r0.right > r0.left { cx - w / 2 } else { 0 };
        let _ = SetWindowPos(hwnd, None, x, r0.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    app.surf = None;
}

fn text(
    app: &App,
    t: &ID2D1RenderTarget,
    s: &str,
    size: f32,
    bold: bool,
    rect: (f32, f32, f32, f32),
    brush: &ID2D1SolidColorBrush,
    align: DWRITE_TEXT_ALIGNMENT,
) {
    unsafe {
        let weight = if bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
        let Ok(fmt) = app.dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("pt-BR"),
        ) else {
            return;
        };
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let wide: Vec<u16> = s.encode_utf16().collect();
        let r = D2D_RECT_F { left: rect.0, top: rect.1, right: rect.2, bottom: rect.3 };
        t.DrawText(&wide, &fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS(0), DWRITE_MEASURING_MODE_NATURAL);
    }
}

fn point(cx: f32, cy: f32, r: f32, a: f32) -> Vector2 {
    Vector2 { x: cx + r * a.cos(), y: cy - r * a.sin() }
}

fn arc(t: &ID2D1RenderTarget, cx: f32, cy: f32, r: f32, from: f32, sweep: f32, brush: &ID2D1SolidColorBrush, w: f32) {
    let steps = ((sweep.abs() / PI) * 40.0).ceil().max(1.0) as i32;
    let mut prev = point(cx, cy, r, from);
    unsafe {
        for i in 1..=steps {
            let a = from + sweep * (i as f32 / steps as f32);
            let p = point(cx, cy, r, a);
            t.DrawLine(prev, p, brush, w, None);
            prev = p;
        }
        let cap = D2D1_ELLIPSE { point: point(cx, cy, r, from), radiusX: w / 2.0, radiusY: w / 2.0 };
        t.FillEllipse(&cap, brush);
        let cap = D2D1_ELLIPSE { point: prev, radiusX: w / 2.0, radiusY: w / 2.0 };
        t.FillEllipse(&cap, brush);
    }
}

fn brush_rgb(t: &ID2D1RenderTarget, c: Rgb, a: f32) -> ID2D1SolidColorBrush {
    unsafe { t.CreateSolidColorBrush(&col(c.0, c.1, c.2, a), None).unwrap() }
}

fn ring(app: &App, t: &ID2D1RenderTarget, cx: f32, cy: f32, r: f32, top: Option<(f64, bool)>, bottom: Option<(f64, bool)>, track: &ID2D1SolidColorBrush) {
    let sweep = PI - 2.0 * GAP;
    let width = 3.0;
    arc(t, cx, cy, r, PI - GAP, -sweep, track, width);
    arc(t, cx, cy, r, PI + GAP, sweep, track, width);
    for (win, from, dir) in [(top, PI - GAP, -1.0f32), (bottom, PI + GAP, 1.0f32)] {
        let Some((pct, live)) = win else { continue };
        let f = (pct / 100.0).clamp(0.0, 1.0) as f32;
        if f <= 0.0 {
            continue;
        }
        let b = brush_rgb(t, color_for(app, Some(pct)), if live { 1.0 } else { 0.4 });
        arc(t, cx, cy, r, from, dir * sweep * f, &b, width);
    }
}

const OPENAI_SVG: &str = include_str!("../../assets/openai-symbol.svg");
const AGY_SVG: &str = include_str!("../../assets/antigravity-symbol.svg");
const CURSOR_SVG: &str = include_str!("../../assets/cursor-symbol.svg");
const CLAUDE_SVG: &str = include_str!("../../assets/claude-symbol.svg");

struct Logo {
    geom: ID2D1PathGeometry,
    vb: (f32, f32, f32, f32),
}

enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Arc(f32, f32, f32, bool, bool, f32, f32),
    Close,
}

struct Scan<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn skip(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b',' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn has_number(&mut self) -> bool {
        self.skip();
        self.i < self.b.len() && matches!(self.b[self.i] as char, '0'..='9' | '-' | '+' | '.')
    }

    fn num(&mut self) -> f32 {
        self.skip();
        let st = self.i;
        if self.i < self.b.len() && matches!(self.b[self.i] as char, '-' | '+') {
            self.i += 1;
        }
        let mut dot = false;
        while self.i < self.b.len() {
            let c = self.b[self.i] as char;
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == '.' && !dot {
                dot = true;
                self.i += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.b[st..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0)
    }

    fn flag(&mut self) -> bool {
        self.skip();
        let v = self.b.get(self.i).map(|c| *c == b'1').unwrap_or(false);
        self.i += 1;
        v
    }
}

fn parse_path(d: &str) -> Vec<Seg> {
    let mut sc = Scan { b: d.as_bytes(), i: 0 };
    let mut out = Vec::new();
    let (mut x, mut y, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut cmd = 'M';
    loop {
        sc.skip();
        if sc.i >= sc.b.len() {
            break;
        }
        let c = sc.b[sc.i] as char;
        if c.is_ascii_alphabetic() {
            cmd = c;
            sc.i += 1;
            if cmd == 'z' || cmd == 'Z' {
                out.push(Seg::Close);
                x = sx;
                y = sy;
                continue;
            }
        } else if !sc.has_number() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            'M' => {
                x = ox + sc.num();
                y = oy + sc.num();
                sx = x;
                sy = y;
                out.push(Seg::Move(x, y));
                cmd = if rel { 'l' } else { 'L' };
            }
            'L' => {
                x = ox + sc.num();
                y = oy + sc.num();
                out.push(Seg::Line(x, y));
            }
            'H' => {
                x = ox + sc.num();
                out.push(Seg::Line(x, y));
            }
            'V' => {
                y = oy + sc.num();
                out.push(Seg::Line(x, y));
            }
            'Q' => {
                let (cx, cy) = (ox + sc.num(), oy + sc.num());
                x = ox + sc.num();
                y = oy + sc.num();
                out.push(Seg::Quad(cx, cy, x, y));
            }
            'C' => {
                let (a, b) = (ox + sc.num(), oy + sc.num());
                let (c2, d2) = (ox + sc.num(), oy + sc.num());
                x = ox + sc.num();
                y = oy + sc.num();
                out.push(Seg::Cubic(a, b, c2, d2, x, y));
            }
            'A' => {
                let (rx, ry, rot) = (sc.num(), sc.num(), sc.num());
                let (large, sweep) = (sc.flag(), sc.flag());
                x = ox + sc.num();
                y = oy + sc.num();
                out.push(Seg::Arc(rx, ry, rot, large, sweep, x, y));
            }
            _ => break,
        }
    }
    out
}

fn build_logo(factory: &ID2D1Factory, svg: &str) -> Option<Logo> {
    let vs = svg.find("viewBox=\"")? + 9;
    let ve = vs + svg[vs..].find('"')?;
    let v: Vec<f32> = svg[vs..ve].split_whitespace().filter_map(|t| t.parse().ok()).collect();
    if v.len() != 4 {
        return None;
    }
    let start = svg.find(" d=\"")? + 4;
    let end = start + svg[start..].find('"')?;
    let segs = parse_path(&svg[start..end]);
    unsafe {
        let geom = factory.CreatePathGeometry().ok()?;
        let sink = geom.Open().ok()?;
        sink.SetFillMode(D2D1_FILL_MODE_WINDING);
        let mut open = false;
        for s in segs {
            match s {
                Seg::Move(x, y) => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                    }
                    sink.BeginFigure(Vector2 { x, y }, D2D1_FIGURE_BEGIN_FILLED);
                    open = true;
                }
                Seg::Line(x, y) => sink.AddLine(Vector2 { x, y }),
                Seg::Quad(a, b, x, y) => sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: Vector2 { x: a, y: b },
                    point2: Vector2 { x, y },
                }),
                Seg::Cubic(a, b, c, d, x, y) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: Vector2 { x: a, y: b },
                    point2: Vector2 { x: c, y: d },
                    point3: Vector2 { x, y },
                }),
                Seg::Arc(rx, ry, rot, large, sweep, x, y) => sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: Vector2 { x, y },
                    size: D2D_SIZE_F { width: rx, height: ry },
                    rotationAngle: rot,
                    sweepDirection: if sweep { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
                    arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                }),
                Seg::Close => {
                    if open {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
            }
        }
        if open {
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        sink.Close().ok()?;
        Some(Logo { geom, vb: (v[0], v[1], v[2], v[3]) })
    }
}

fn draw_logo(t: &ID2D1RenderTarget, logo: Option<&Logo>, cx: f32, cy: f32, size: f32, brush: &ID2D1SolidColorBrush) {
    let Some(l) = logo else { return };
    let k = size / l.vb.2.max(l.vb.3);
    let tr = Matrix3x2 { m11: k, m12: 0.0, m21: 0.0, m22: k, m31: cx - (l.vb.0 + l.vb.2 / 2.0) * k, m32: cy - (l.vb.1 + l.vb.3 / 2.0) * k };
    unsafe {
        t.SetTransform(&tr);
        t.FillGeometry(&l.geom, brush, None);
        t.SetTransform(&Matrix3x2::identity());
    }
}

struct Brushes {
    bg: ID2D1SolidColorBrush,
    track: ID2D1SolidColorBrush,
    white: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    claude: ID2D1SolidColorBrush,
    agy: ID2D1SolidColorBrush,
}

fn live_window(w: &UsageWindow, stale: bool) -> bool {
    w.resets_at.map(|r| r > now_secs()).unwrap_or(true) && !stale
}

fn step_anim(app: &mut App) -> bool {
    let n = visible(app).len();
    app.levels.resize(n, 0.0);
    let mut moving = false;
    for (i, l) in app.levels.iter_mut().enumerate() {
        let target = if app.hover == Some(i) { 1.0 } else { 0.0 };
        if (*l - target).abs() > 0.001 {
            *l = if *l < target { (*l + ANIM_STEP).min(target) } else { (*l - ANIM_STEP).max(target) };
            moving = true;
        }
    }
    moving
}

fn block(app: &App, t: &ID2D1RenderTarget, bx: f32, lvl: f32, snap: &Snapshot, br: &Brushes) {
    let usage = snap.usage.as_ref();
    let logo = app.logos.iter().find(|(id, _)| *id == snap.id).map(|(_, l)| l);
    let lb = match snap.id {
        ProviderId::ClaudeCode => &br.claude,
        ProviderId::Antigravity => &br.agy,
        _ => &br.white,
    };
    let cy = H_COLLAPSED / 2.0;
    let e = lvl * lvl * (3.0 - 2.0 * lvl);
    let s = 1.0 + HOVER_SCALE * e;
    unsafe {
        if e > 0.0 {
            let hl = brush_rgb(t, (0.0, 0.0, 0.0), 0.38 * e);
            t.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: bx - 1.0, top: 3.0, right: bx + BW - 1.0, bottom: H_COLLAPSED - 3.0 }, radiusX: 13.0, radiusY: 13.0 },
                &hl,
            );
        }
        let cx = bx + BW / 2.0;
        t.SetTransform(&Matrix3x2 { m11: s, m12: 0.0, m21: 0.0, m22: s, m31: cx * (1.0 - s), m32: cy * (1.0 - s) });
    }
    draw_logo(t, logo, bx + 15.5, cy, 20.0, lb);
    let state = |i: usize| usage.and_then(|u| u.windows.get(i)).map(|w| (w.used_percent, live_window(w, snap.stale)));
    ring(app, t, bx + 40.0, cy, 9.0, state(0), state(1), &br.track);
    unsafe {
        t.SetTransform(&Matrix3x2::identity());
    }
}

fn tip_height(snap: &Snapshot) -> f32 {
    let rows = match &snap.usage {
        Some(u) => u.windows.len().min(4) + u.plan.is_some() as usize + 1,
        None => 3,
    };
    28.0 + rows as f32 * 17.0 + 8.0
}

fn draw_tip(app: &App, t: &ID2D1RenderTarget, snap: &Snapshot, br: &Brushes, w: f32, h: f32) {
    unsafe {
        t.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h }, radiusX: 12.0, radiusY: 12.0 },
            &br.bg,
        );
    }
    let (lx, rx) = (12.0, w - 12.0);
    text(app, t, snap.id.label(), 11.0, true, (lx, 4.0, rx, 24.0), &br.white, DWRITE_TEXT_ALIGNMENT_LEADING);
    let rh = 17.0;
    let mut y = 28.0;
    match &snap.usage {
        Some(u) => {
            for win in u.windows.iter().take(4) {
                let name = if win.label == "W" { "Semana".to_string() } else { win.label.clone() };
                let c = brush_rgb(t, color_for(app, Some(win.used_percent)), if live_window(win, snap.stale) { 1.0 } else { 0.5 });
                text(app, t, &name, 10.0, false, (lx, y, lx + 44.0, y + rh), &br.muted, DWRITE_TEXT_ALIGNMENT_LEADING);
                text(app, t, &format!("{:.0}%", win.used_percent), 10.0, true, (lx + 44.0, y, lx + 80.0, y + rh), &c, DWRITE_TEXT_ALIGNMENT_LEADING);
                let reset = fmt_reset(win.resets_at).unwrap_or_else(|| "renovada".into());
                text(app, t, &reset, 10.0, false, (lx + 80.0, y, rx, y + rh), &br.muted, DWRITE_TEXT_ALIGNMENT_TRAILING);
                y += rh;
            }
            if let Some(p) = &u.plan {
                text(app, t, "Plano", 10.0, false, (lx, y, lx + 60.0, y + rh), &br.muted, DWRITE_TEXT_ALIGNMENT_LEADING);
                text(app, t, p, 10.0, false, (lx + 60.0, y, rx, y + rh), &br.white, DWRITE_TEXT_ALIGNMENT_TRAILING);
                y += rh;
            }
            let age = now_secs().saturating_sub(u.observed_at) / 60;
            text(app, t, "Lido há", 10.0, false, (lx, y, lx + 60.0, y + rh), &br.muted, DWRITE_TEXT_ALIGNMENT_LEADING);
            text(app, t, &format!("{age} min{}", if snap.stale { " (antigo)" } else { "" }), 10.0, false, (lx + 60.0, y, rx, y + rh), &br.white, DWRITE_TEXT_ALIGNMENT_TRAILING);
        }
        None => {
            let m = snap.error.as_ref().map(|e| e.to_string()).unwrap_or_else(|| "sem dados".into());
            text(app, t, &m, 10.0, false, (lx, y, rx, y + 3.0 * rh), &br.muted, DWRITE_TEXT_ALIGNMENT_LEADING);
        }
    }
}

fn make_brushes(t: &ID2D1RenderTarget) -> Brushes {
    let mk = |c: D2D1_COLOR_F| unsafe { t.CreateSolidColorBrush(&c, None).unwrap() };
    Brushes {
        bg: mk(col(0.075, 0.08, 0.115, 1.0)),
        track: mk(col(0.2, 0.21, 0.27, 1.0)),
        white: mk(col(0.95, 0.95, 0.97, 1.0)),
        muted: mk(col(0.6, 0.62, 0.7, 1.0)),
        claude: mk(col(0.851, 0.467, 0.341, 1.0)),
        agy: mk(col(0.192, 0.525, 1.0, 1.0)),
    }
}

fn make_surface(factory: &ID2D1Factory, w: i32, h: i32) -> Option<Surface> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        SelectObject(dc, bmp.into());
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 0.0,
            dpiY: 0.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let rt = factory.CreateDCRenderTarget(&props).ok()?;
        Some(Surface { dc, bmp, rt, w, h })
    }
}

fn present(factory: &ID2D1Factory, slot: &mut Option<Surface>, hwnd: HWND, w: i32, h: i32, scale: f32, draw: &dyn Fn(&ID2D1RenderTarget)) {
    if slot.as_ref().map(|s| s.w != w || s.h != h).unwrap_or(true) {
        *slot = make_surface(factory, w, h);
    }
    let Some(s) = slot.as_ref() else { return };
    unsafe {
        let rect = windows::Win32::Foundation::RECT { left: 0, top: 0, right: w, bottom: h };
        if s.rt.BindDC(s.dc, &rect).is_err() {
            *slot = None;
            return;
        }
        let rt: &ID2D1RenderTarget = &s.rt;
        rt.SetDpi(96.0 * scale, 96.0 * scale);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        rt.BeginDraw();
        rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
        draw(rt);
        if rt.EndDraw(None, None).is_err() {
            *slot = None;
            return;
        }
        let size = windows::Win32::Foundation::SIZE { cx: w, cy: h };
        let src = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = UpdateLayeredWindow(hwnd, None, None, Some(&size), Some(s.dc), Some(&src), windows::Win32::Foundation::COLORREF(0), Some(&blend), ULW_ALPHA);
    }
}

fn draw_bar(app: &App, t: &ID2D1RenderTarget) {
    let br = make_brushes(t);
    let wd = width_dip(app);
    unsafe {
        t.FillRoundedRectangle(
            &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: wd, bottom: H_COLLAPSED }, radiusX: RADIUS, radiusY: RADIUS },
            &br.bg,
        );
    }
    for (i, sn) in visible(app).iter().enumerate() {
        block(app, t, PAD + i as f32 * BW, app.levels.get(i).copied().unwrap_or(0.0), sn, &br);
    }
}

fn draw_tip_window(app: &App, t: &ID2D1RenderTarget) {
    let Some(idx) = app.hover else { return };
    let snaps = visible(app);
    let Some(sn) = snaps.get(idx) else { return };
    let br = make_brushes(t);
    draw_tip(app, t, sn, &br, TIP_W, tip_height(sn));
}

fn redraw_bar(hwnd: HWND, app: &mut App) {
    let (w, h) = ((width_dip(app) * app.scale) as i32, height(app));
    let mut slot = app.surf.take();
    present(&app.factory, &mut slot, hwnd, w, h, app.scale, &|t| draw_bar(app, t));
    app.surf = slot;
}

fn redraw_tip(app: &mut App) {
    let snaps = visible(app);
    let Some(sn) = app.hover.and_then(|i| snaps.get(i)) else { return };
    let (w, h) = ((TIP_W * app.scale) as i32, (tip_height(sn) * app.scale) as i32);
    let mut slot = app.tip_surf.take();
    present(&app.factory, &mut slot, app.tip, w, h, app.scale, &|t| draw_tip_window(app, t));
    app.tip_surf = slot;
}

fn hide_tip(app: &mut App) {
    app.hover = None;
    unsafe {
        let _ = ShowWindow(app.tip, SW_HIDE);
    }
}

fn show_tip(bar: HWND, app: &mut App, idx: usize) {
    let snaps = visible(app);
    let Some(sn) = snaps.get(idx) else { return };
    let (w, h) = ((TIP_W * app.scale) as i32, (tip_height(sn) * app.scale) as i32);
    app.hover = Some(idx);
    unsafe {
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(bar, &mut r);
        let cx = r.left + ((PAD + (idx as f32 + 0.5) * BW) * app.scale) as i32;
        let mon = MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let work = mi.rcWork;
        let gap = (6.0 * app.scale) as i32;
        let x = (cx - w / 2).clamp(work.left + 4, (work.right - w - 4).max(work.left + 4));
        let below = r.bottom + gap;
        let y = if below + h <= work.bottom { below } else { (r.top - gap - h).max(work.top) };
        let _ = SetWindowPos(app.tip, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
    redraw_tip(app);
    unsafe {
        let _ = ShowWindow(app.tip, SW_SHOWNOACTIVATE);
    }
}

fn ctl_button_at(x_dip: f32) -> Option<usize> {
    (0..2).find(|i| (x_dip - (CTL_R + 1.0 + *i as f32 * (CTL_R * 2.0 + 2.0))).abs() <= CTL_R)
}

fn place_ctl(bar: HWND, app: &App) {
    let (w, h) = ((CTL_W * app.scale) as i32, (CTL_H * app.scale) as i32);
    let gap = (3.0 * app.scale) as i32;
    unsafe {
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(bar, &mut r);
        let mon = MonitorFromWindow(bar, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let work = mi.rcWork;
        let (mut x, mut y) = (r.right - w, r.top - gap - h);
        if y < work.top {
            y = r.top;
            x = r.right + gap;
            if x + w > work.right {
                x = r.left - gap - w;
            }
        }
        let _ = SetWindowPos(app.ctl, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
    }
}

fn draw_ctl(app: &App, t: &ID2D1RenderTarget) {
    let br = make_brushes(t);
    let hot_close = unsafe { t.CreateSolidColorBrush(&col(1.0, 0.271, 0.227, 1.0), None).unwrap() };
    let hot_min = unsafe { t.CreateSolidColorBrush(&col(0.27, 0.29, 0.38, 1.0), None).unwrap() };
    for i in 0..2usize {
        let cx = CTL_R + 1.0 + i as f32 * (CTL_R * 2.0 + 2.0);
        let cy = CTL_H / 2.0;
        let hot = app.ctl_hover == Some(i);
        let fill = if hot { if i == 1 { &hot_close } else { &hot_min } } else { &br.bg };
        let glyph = if hot { &br.white } else { &br.muted };
        unsafe {
            t.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { x: cx, y: cy }, radiusX: CTL_R, radiusY: CTL_R }, fill);
            if i == 0 {
                t.DrawLine(Vector2 { x: cx - 4.0, y: cy + 1.5 }, Vector2 { x: cx + 4.0, y: cy + 1.5 }, glyph, 1.4, None);
            } else {
                t.DrawLine(Vector2 { x: cx - 3.5, y: cy - 3.5 }, Vector2 { x: cx + 3.5, y: cy + 3.5 }, glyph, 1.4, None);
                t.DrawLine(Vector2 { x: cx + 3.5, y: cy - 3.5 }, Vector2 { x: cx - 3.5, y: cy + 3.5 }, glyph, 1.4, None);
            }
        }
    }
}

fn redraw_ctl(app: &mut App) {
    let (w, h) = ((CTL_W * app.scale) as i32, (CTL_H * app.scale) as i32);
    let mut slot = app.ctl_surf.take();
    present(&app.factory, &mut slot, app.ctl, w, h, app.scale, &|t| draw_ctl(app, t));
    app.ctl_surf = slot;
}

fn show_ctl(bar: HWND, app: &mut App) {
    place_ctl(bar, app);
    redraw_ctl(app);
    unsafe {
        let _ = ShowWindow(app.ctl, SW_SHOWNOACTIVATE);
        SetTimer(Some(bar), HIDE_ID, 150, None);
    }
}

fn hide_ctl(app: &mut App) {
    app.ctl_hover = None;
    unsafe {
        let _ = ShowWindow(app.ctl, SW_HIDE);
    }
}

fn tray_icon_data(bar: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: bar,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        nid.hIcon = LoadIconW(Some(hinst.into()), PCWSTR(1usize as *const u16)).or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default();
    }
    for (i, c) in "AgentMeter".encode_utf16().enumerate() {
        nid.szTip[i] = c;
    }
    nid
}

fn tray_add(bar: HWND) {
    let nid = tray_icon_data(bar);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn tray_remove(bar: HWND) {
    let nid = tray_icon_data(bar);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn minimize_to_tray(bar: HWND, app: &mut App) {
    hide_tip(app);
    hide_ctl(app);
    tray_add(bar);
    unsafe {
        let _ = ShowWindow(bar, SW_HIDE);
    }
}

fn restore_from_tray(bar: HWND) {
    tray_remove(bar);
    unsafe {
        let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
    }
}

unsafe extern "system" fn ctl_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut ev);
            let x = (lp.0 & 0xFFFF) as i16 as f32;
            APP.with(|a| {
                if let Ok(mut g) = a.try_borrow_mut() {
                    if let Some(app) = g.as_mut() {
                        let idx = ctl_button_at(x / app.scale);
                        if idx != app.ctl_hover {
                            app.ctl_hover = idx;
                            redraw_ctl(app);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            APP.with(|a| {
                if let Ok(mut g) = a.try_borrow_mut() {
                    if let Some(app) = g.as_mut() {
                        if app.ctl_hover.is_some() {
                            app.ctl_hover = None;
                            redraw_ctl(app);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xFFFF) as i16 as f32;
            let bar = APP.with(|a| {
                a.try_borrow().ok().and_then(|g| g.as_ref().map(|app| (ctl_button_at(x / app.scale), GetParent(hwnd).ok(), app.bar)))
            });
            if let Some((Some(idx), _, bar)) = bar {
                if idx == 0 {
                    APP.with(|a| {
                        if let Ok(mut g) = a.try_borrow_mut() {
                            if let Some(app) = g.as_mut() {
                                minimize_to_tray(bar, app);
                            }
                        }
                    });
                } else {
                    let _ = DestroyWindow(bar);
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn tray_menu(bar: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_RESTORE, w!("Mostrar"));
        let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Sair"));
        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(bar);
        let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD, pt.x, pt.y, Some(0), bar, None);
        let _ = DestroyMenu(menu);
        match cmd.0 as usize {
            ID_RESTORE => restore_from_tray(bar),
            ID_EXIT => {
                let _ = DestroyWindow(bar);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn tip_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(-1),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn cursor_over(hwnd: HWND) -> bool {
    unsafe {
        let mut p = windows::Win32::Foundation::POINT::default();
        let mut r = windows::Win32::Foundation::RECT::default();
        let _ = GetCursorPos(&mut p);
        let _ = GetWindowRect(hwnd, &mut r);
        p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if wp.0 == ANIM_ID => {
            let moving = APP.with(|a| {
                if let Ok(mut g) = a.try_borrow_mut() {
                    if let Some(app) = g.as_mut() {
                        let m = step_anim(app);
                        redraw_bar(hwnd, app);
                        return m;
                    }
                }
                false
            });
            if !moving {
                let _ = KillTimer(Some(hwnd), ANIM_ID);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == HIDE_ID => {
            let gone = APP.with(|a| {
                a.try_borrow().ok().and_then(|g| g.as_ref().map(|app| !cursor_over(hwnd) && !cursor_over(app.ctl))).unwrap_or(false)
            });
            if gone {
                let _ = KillTimer(Some(hwnd), HIDE_ID);
                APP.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(app) = g.as_mut() {
                            hide_ctl(app);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => restore_from_tray(hwnd),
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            APP.with(|a| {
                if let Ok(mut g) = a.try_borrow_mut() {
                    if let Some(app) = g.as_mut() {
                        app.engine.refresh();
                        let wd = width_dip(app);
                        if (wd - app.last_w).abs() > 0.5 {
                            app.last_w = wd;
                            apply_size(hwnd, app);
                            hide_tip(app);
                            if IsWindowVisible(app.ctl).as_bool() {
                                place_ctl(hwnd, app);
                            }
                        }
                        redraw_bar(hwnd, app);
                        if let Some(i) = app.hover {
                            show_tip(hwnd, app, i);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        WM_NCMOUSEMOVE => {
            let mut ev = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut ev);
            let mut pt = windows::Win32::Foundation::POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            APP.with(|a| {
                if let Ok(mut g) = a.try_borrow_mut() {
                    if let Some(app) = g.as_mut() {
                        let x = pt.x as f32 / app.scale - PAD;
                        let n = visible(app).len();
                        let idx = if x >= 0.0 && ((x / BW) as usize) < n { Some((x / BW) as usize) } else { None };
                        if !IsWindowVisible(app.ctl).as_bool() {
                            show_ctl(hwnd, app);
                        }
                        if idx != app.hover {
                            match idx {
                                Some(i) => show_tip(hwnd, app, i),
                                None => hide_tip(app),
                            }
                            SetTimer(Some(hwnd), ANIM_ID, 16, None);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_NCMOUSELEAVE | WM_NCLBUTTONDOWN => {
            if msg == WM_NCLBUTTONDOWN || !cursor_over(hwnd) {
                APP.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(app) = g.as_mut() {
                            hide_tip(app);
                            if msg == WM_NCLBUTTONDOWN {
                                hide_ctl(app);
                            }
                        }
                    }
                });
                SetTimer(Some(hwnd), ANIM_ID, 16, None);
            }
            if msg == WM_NCLBUTTONDOWN {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            LRESULT(0)
        }
        WM_NCRBUTTONUP => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            tray_remove(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let scale = std::env::var("AGENTMETER_SCALE").ok().and_then(|v| v.parse::<f32>().ok()).filter(|v| *v >= 0.5 && *v <= 8.0).unwrap_or(GetDpiForSystem() as f32 / 96.0);

        let mut engine = Engine::new(providers::monitored(), 20);
        engine.refresh();
        let mut logos = Vec::new();
        for (id, svg) in [
            (ProviderId::Codex, OPENAI_SVG),
            (ProviderId::ClaudeCode, CLAUDE_SVG),
            (ProviderId::Antigravity, AGY_SVG),
            (ProviderId::Cursor, CURSOR_SVG),
        ] {
            if let Some(l) = build_logo(&factory, svg) {
                logos.push((id, l));
            }
        }
        let mut app = App {
            engine,
            surf: None,
            factory,
            dwrite,
            logos,
            last_w: 0.0,
            colors: RefCell::new(HashMap::new()),
            tip: HWND::default(),
            tip_surf: None,
            hover: None,
            levels: Vec::new(),
            scale,
            bar: HWND::default(),
            ctl: HWND::default(),
            ctl_surf: None,
            ctl_hover: None,
        };
        app.last_w = width_dip(&app);

        let hinst = GetModuleHandleW(None)?;
        let class = w!("AgentMeter");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let tip_class = w!("AgentMeterTip");
        let wct = WNDCLASSW {
            lpfnWndProc: Some(tip_proc),
            hInstance: hinst.into(),
            lpszClassName: tip_class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wct);

        let ctl_class = w!("AgentMeterCtl");
        let wcc = WNDCLASSW {
            lpfnWndProc: Some(ctl_proc),
            hInstance: hinst.into(),
            lpszClassName: ctl_class,
            hCursor: LoadCursorW(None, IDC_HAND)?,
            ..Default::default()
        };
        RegisterClassW(&wcc);

        let sw = GetSystemMetrics(SM_CXSCREEN);
        let wpx = (width_dip(&app) * scale) as i32;
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class,
            PCWSTR::null(),
            WS_POPUP,
            (sw - wpx) / 2,
            (10.0 * scale) as i32,
            wpx,
            (H_COLLAPSED * scale) as i32,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        app.tip = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            tip_class,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        app.ctl = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            ctl_class,
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;
        app.bar = hwnd;
        apply_size(hwnd, &mut app);
        redraw_bar(hwnd, &mut app);
        APP.with(|a| *a.borrow_mut() = Some(app));
        SetTimer(Some(hwnd), TIMER_ID, 5_000, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}
