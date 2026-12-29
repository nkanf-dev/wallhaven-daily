use crate::config;
use crate::engine::{Engine, PoolItem, Style};
use crate::win;
use gpui_kit::base::{Scrollbar, ScrollbarMode, ScrollbarStyles};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

// Cool Abyss palette (matching user's pa-gui-proto theme)
mod pal {
    pub const BG_WINDOW: u32 = 0x0d1116;
    pub const BG_SIDEBAR: u32 = 0x101419;
    pub const BG_BASE: u32 = 0x12161b;
    pub const BG_CARD: u32 = 0x15191e;
    pub const BG_ELEVATED: u32 = 0x1d2126;
    pub const BG_HOVER: u32 = 0x202428;
    pub const BG_ACTIVE: u32 = 0x25292d;
    pub const BORDER_SUBTLE: u32 = 0x272c31;
    pub const BORDER_STRONG: u32 = 0x3f444a;
    pub const ACCENT: u32 = 0x55bfd1;
    pub const ACCENT_SOFT: u32 = 0x132f34;
    pub const TEXT_PRIMARY: u32 = 0xd2d6da;
    pub const TEXT_SECONDARY: u32 = 0xb3b6b9;
    pub const TEXT_MUTED: u32 = 0x909294;
    pub const SUCCESS: u32 = 0x88ca91;
    pub const ERROR: u32 = 0xdf746b;
}

const R: f32 = 4.0; // Standard 4px corner radius matching user's UI conventions

#[derive(Clone)]
pub enum AppCmd {
    TogglePreview,
    OpenConsole,
    UpdateNow,
    RandomNext,
    RefillPool,
    ToggleAutoStart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleTab {
    General,
    Pool,
    History,
}

fn window_opts_preview(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1180.0), px(700.0)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("__whd_preview__".into()), appears_transparent: true, traffic_light_position: None }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        app_owns_titlebar_drag: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        window_decorations: None,
        display_id: None,
        app_id: Some("wallhaven-daily-preview".to_string()),
        ..Default::default()
    }
}

fn window_opts_console(cx: &App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(980.0), px(680.0)), cx))),
        titlebar: Some(TitlebarOptions { title: Some("Wallhaven Daily".into()), appears_transparent: false, traffic_light_position: None }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        app_owns_titlebar_drag: false,
        is_resizable: true,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        window_decorations: None,
        display_id: None,
        app_id: Some("wallhaven-daily-console".to_string()),
        ..Default::default()
    }
}

static CMD_TX: OnceLock<Mutex<async_channel::Sender<AppCmd>>> = OnceLock::new();

pub fn send_app_cmd(cmd: AppCmd) {
    // Used when Console is embedded inside a full daemon; in child process it calls local handlers.
    if let Some(tx) = CMD_TX.get() {
        if let Ok(g) = tx.lock() { let _ = g.try_send(cmd); }
    }
}

/// Open a local command pipe/file signal so console child buttons can talk to running daemon
fn signal_daemon(cmd: &str) {
    let dir = config::load().data_dir;
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("cmd.signal");
    let _ = std::fs::write(&p, cmd);
}

pub fn run_preview_child_window(engine: Arc<Engine>) {
    std::thread::spawn(|| crate::win::apply_icon_to_current_process_windows());
    gpui_kit::application().run(move |cx| {
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        gpui_kit::init(cx);
        let opts = window_opts_preview(cx);
        let eng = engine.clone();
        let task = cx.open_window(opts, move |window, cx| cx.new(|cx| PreviewView::new(eng, window, cx)));
        cx.spawn(async move |cx: &mut AsyncApp| {
            if task.await.is_ok() {
                let _ = cx.update(|_cx| crate::win::focus_and_center_preview());
            }
        }).detach();
    });
}

pub fn run_console_child_window(engine: Arc<Engine>) {
    std::thread::spawn(|| crate::win::apply_icon_to_current_process_windows());
    gpui_kit::application().run(move |cx| {
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        gpui_kit::init(cx);
        let opts = window_opts_console(cx);
        let eng = engine.clone();
        let task = cx.open_window(opts, move |window, cx| cx.new(|cx| ConsoleView::new(eng, ConsoleTab::General, window, cx)));
        cx.spawn(async move |_cx: &mut AsyncApp| { let _ = task.await; }).detach();
    });
}

// ---------------------------------------------------------------------------
// PreviewView: large image preview (desktop unchanged until Enter)
// ---------------------------------------------------------------------------

struct PreviewView {
    engine: Arc<Engine>,
    pool: Vec<PoolItem>,
    idx: usize,
    style_filter: Option<Style>,
    focus_handle: FocusHandle,
    image_cache: Entity<RetainAllImageCache>,
    thumb_cache: Entity<RetainAllImageCache>,
    hovered_thumb: Option<usize>,
    hover_toolbar: bool,
    watch_started: bool,
}

impl PreviewView {
    fn new(engine: Arc<Engine>, window: &mut Window, cx: &mut App) -> Self {
        let image_cache = RetainAllImageCache::new(cx);
        let thumb_cache = RetainAllImageCache::new(cx);
        let pool = engine.load_pool();
        let mut s = Self {
            engine,
            pool,
            idx: 0,
            style_filter: None,
            focus_handle: cx.focus_handle(),
            image_cache,
            thumb_cache,
            hovered_thumb: None,
            hover_toolbar: false,
            watch_started: false,
        };
        if !s.filtered().is_empty() {
            use rand::seq::IteratorRandom;
            if let Some(k) = (0..s.filtered().len()).choose(&mut rand::thread_rng()) { s.idx = k; }
        }
        window.focus(&s.focus_handle, cx);
        s
    }

    fn start_pool_watch(&mut self, cx: &mut Context<Self>) {
        let eng_poll = self.engine.clone();
        if self.pool.len() < self.engine.cfg.pool_target {
            let eng2 = eng_poll.clone();
            std::thread::spawn(move || { let _ = eng2.refill_pool(10); });
        }
        cx.spawn(async move |this_weak, cx: &mut AsyncApp| {
            loop {
                let _ = cx.background_executor().timer(Duration::from_millis(1500)).await;
                let loaded = eng_poll.load_pool();
                if this_weak.upgrade().is_none() { break; }
                let _ = this_weak.update(cx, |view, cx| {
                    if loaded.len() != view.pool.len() {
                        view.pool = loaded;
                        view.clamp_idx();
                        cx.notify();
                    }
                });
            }
        }).detach();
    }

    fn filtered(&self) -> Vec<(usize, PoolItem)> {
        self.pool.iter().cloned().enumerate()
            .filter(|(_, p)| self.style_filter.map(|st| p.style == st.as_str()).unwrap_or(true))
            .collect()
    }

    fn clamp_idx(&mut self) {
        let n = self.filtered().len();
        if n == 0 { self.idx = 0; } else if self.idx >= n { self.idx = 0; }
    }

    fn step(&mut self, dir: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.filtered().len();
        if n == 0 { return; }
        self.idx = ((self.idx as isize) + dir).rem_euclid(n as isize) as usize;
        self.clear_big_cache(window, cx);
        cx.notify();
    }

    fn clear_big_cache(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.image_cache.update(cx, |c, cx| c.clear(window, cx));
    }

    fn current_item(&self) -> Option<PoolItem> {
        self.filtered().get(self.idx).map(|(_, p)| p.clone())
    }

    fn apply_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.current_item() {
            let path = self.engine.cache_dir().join(&item.file);
            if self.engine.apply_local(&path, Style::from_str(&item.style)).is_ok() {
                self.clear_big_cache(window, cx);
                window.remove_window();
            }
        }
    }

    fn delete_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = self.current_item() {
            let _ = std::fs::remove_file(self.engine.cache_dir().join(&item.file));
            let thumb = self.engine.ensure_thumb(&item);
            if thumb.exists() { let _ = std::fs::remove_file(thumb); }
            self.pool.retain(|p| p.id != item.id);
            let _ = self.engine.save_pool(&self.pool);
            self.clamp_idx();
            self.clear_big_cache(window, cx);
            if self.pool.len() < 12 {
                let eng = self.engine.clone();
                std::thread::spawn(move || { let _ = eng.refill_pool(8); });
            }
            cx.notify();
        }
    }

    fn cycle_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.style_filter = match self.style_filter {
            None => Some(Style::Minimalism),
            Some(Style::Minimalism) => Some(Style::Anime),
            Some(Style::Anime) => None,
        };
        self.idx = 0;
        self.clear_big_cache(window, cx);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "left" | "a" => { self.step(-1, window, cx); cx.stop_propagation(); }
            "right" | "d" => { self.step(1, window, cx); cx.stop_propagation(); }
            "enter" => { self.apply_current(window, cx); cx.stop_propagation(); }
            "escape" => { self.clear_big_cache(window, cx); window.remove_window(); cx.stop_propagation(); }
            "delete" | "backspace" => { self.delete_current(window, cx); cx.stop_propagation(); }
            "tab" => { self.cycle_style(window, cx); cx.stop_propagation(); }
            _ => {}
        }
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let dy = match ev.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y),
            ScrollDelta::Lines(p) => p.y,
            ScrollDelta::Pages(p) => p.y * 5.0,
        };
        if dy.abs() < 0.1 { return; }
        if dy > 0.0 { self.step(1, window, cx); } else { self.step(-1, window, cx); }
        cx.stop_propagation();
    }
}

fn icon_svg(kind: &str, color: u32, size_px: f32) -> Svg {
    let c = format!("#{color:06x}");
    let body: String = match kind {
        "check" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6L9 17l-5-5"/></svg>"#),
        "trash" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6"/></svg>"#),
        "close" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round"><path d="M18 6L6 18M6 6l12 12"/></svg>"#),
        "refresh" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36M21 3v6h-6"/></svg>"#),
        "mountain" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 19L10 7l4 7 2-3 5 8H3z"/></svg>"#),
        "spark" => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l2.4 6.6L21 12l-6.6 2.4L12 21l-2.4-6.6L3 12l6.6-2.4L12 3z"/></svg>"#),
        _ => format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{size_px}" height="{size_px}" viewBox="0 0 24 24" fill="none" stroke="{c}" stroke-width="2"><rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><rect x="14" y="14" width="6" height="6" rx="1"/></svg>"#),
    };
    svg().data(body.as_bytes()).size(px(size_px)).text_color(rgb(color))
}

impl Render for PreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.watch_started {
            self.watch_started = true;
            self.start_pool_watch(cx);
        }
        let filtered = self.filtered();
        let n = filtered.len();
        let cur = self.current_item();

        let big_view: AnyElement = if let Some(item) = &cur {
            let full_path = self.engine.cache_dir().join(&item.file);
            img(full_path)
                .w_full().h_full().min_w(px(0.0)).min_h(px(0.0))
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div().size_full().bg(rgb(pal::BG_BASE)).into_any_element()
        };

        let mut strip = div().flex().flex_row().gap(px(6.0)).items_center();
        if n > 0 {
            for offset in -3..=3isize {
                let fi = ((self.idx as isize) + offset).rem_euclid(n as isize) as usize;
                let (_, item) = &filtered[fi];
                let is_sel = fi == self.idx;
                let thumb_path = self.engine.ensure_thumb(item);
                let hovered = self.hovered_thumb == Some(fi);
                let thumb_card = div()
                    .id(("pv-thumb", fi as u64))
                    .w(px(if is_sel { 132.0 } else { 116.0 }))
                    .h(px(if is_sel { 74.0 } else { 64.0 }))
                    .rounded(px(R))
                    .overflow_hidden()
                    .border_1()
                    .border_color(if is_sel { rgb(pal::ACCENT) } else if hovered { rgb(pal::BORDER_STRONG) } else { rgb(pal::BORDER_SUBTLE) })
                    .cursor_pointer()
                    .opacity(if is_sel { 1.0 } else { 0.78 })
                    .on_hover(cx.listener(move |this, h: &bool, _w, cx| {
                        this.hovered_thumb = if *h { Some(fi) } else { None };
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _ev, window, cx| {
                        this.idx = fi;
                        this.clear_big_cache(window, cx);
                        cx.notify();
                    }))
                    .child(img(thumb_path).w_full().h_full().object_fit(ObjectFit::Cover));
                strip = strip.child(thumb_card);
            }
        }

        let (icon_kind, icon_col) = match self.style_filter {
            Some(Style::Minimalism) => ("mountain", pal::ACCENT),
            Some(Style::Anime) => ("spark", pal::ACCENT),
            None => ("all", pal::TEXT_PRIMARY),
        };
        let style_badge = div()
            .id("style-badge")
            .w(px(32.0)).h(px(32.0))
            .rounded(px(R))
            .bg(rgba(0x101419e6))
            .border_1().border_color(rgba(0x272c31ee))
            .cursor_pointer()
            .flex().items_center().justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _ev, window, cx| {
                this.cycle_style(window, cx);
            }))
            .child(icon_svg(icon_kind, icon_col, 18.0));

        let tb = div()
            .id("toolbar")
            .flex().flex_row().gap(px(6.0))
            .child(icon_btn("btn-refresh", "refresh", pal::TEXT_PRIMARY, cx, |this, _ev, _w, _cx| {
                let eng = this.engine.clone();
                std::thread::spawn(move || { let _ = eng.refill_pool(8); });
            }))
            .child(icon_btn("btn-trash", "trash", pal::ERROR, cx, |this, _ev, window, cx| {
                this.delete_current(window, cx);
            }))
            .child(icon_btn("btn-close", "close", pal::TEXT_SECONDARY, cx, |this, _ev, window, cx| {
                this.clear_big_cache(window, cx);
                window.remove_window();
            }))
            .child(
                div().id("btn-ok").w(px(34.0)).h(px(32.0)).rounded(px(R))
                    .bg(rgba(0x132f34f2)).border_1().border_color(rgb(pal::ACCENT))
                    .cursor_pointer().flex().items_center().justify_center()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _ev, window, cx| {
                        this.apply_current(window, cx);
                    }))
                    .child(icon_svg("check", pal::ACCENT, 18.0))
            );

        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .on_mouse_down_out(cx.listener(|this, _ev: &MouseDownEvent, window, cx| {
                this.clear_big_cache(window, cx);
                window.remove_window();
            }))
            .w_full().h_full().min_w(px(0.0)).min_h(px(0.0))
            .relative()
            .overflow_hidden()
            .bg(rgb(pal::BG_WINDOW))
            // Full-bleed image
            .child(
                div().absolute().top(px(0.0)).left(px(0.0)).w_full().h_full()
                    .child(image_cache_wrap(&self.image_cache, big_view))
            )
            .child(div().absolute().top(px(16.0)).left(px(16.0)).child(style_badge))
            .child(div().absolute().top(px(16.0)).right(px(16.0)).child(tb))
            .child(
                div().absolute().bottom(px(16.0)).left(px(0.0)).w_full()
                    .flex().flex_row().justify_center()
                    .child(
                        div()
                            .py(px(8.0)).px(px(10.0))
                            .rounded(px(R))
                            .bg(rgba(0x101419ee))
                            .border_1().border_color(rgb(pal::BORDER_SUBTLE))
                            .child(image_cache_wrap(&self.thumb_cache, strip.into_any_element()))
                    )
            )
    }
}

fn icon_btn(id: &'static str, kind: &str, col: u32, cx: &mut Context<PreviewView>, handler: impl Fn(&mut PreviewView, &MouseDownEvent, &mut Window, &mut Context<PreviewView>) + 'static) -> Stateful<Div> {
    div().id(id).w(px(34.0)).h(px(32.0)).rounded(px(R))
        .bg(rgba(0x101419e6)).border_1().border_color(rgba(0x272c31ee))
        .cursor_pointer().flex().items_center().justify_center()
        .on_mouse_down(MouseButton::Left, cx.listener(handler))
        .child(icon_svg(kind, col, 18.0))
}

fn image_cache_wrap(cache: &Entity<RetainAllImageCache>, child: AnyElement) -> AnyElement {
    image_cache(cache.clone()).size_full().child(child).into_any_element()
}

struct ConsoleView {
    engine: Arc<Engine>,
    tab: ConsoleTab,
    focus_handle: FocusHandle,
    pool_scroll: ScrollHandle,
    hist_scroll: ScrollHandle,
    dragging_bar: Option<(bool, f32, f32, f32)>,
    hover_pool_bar: bool,
    hover_hist_bar: bool,
    toast: String,
    pool_cache: Vec<PoolItem>,
    history_cache: Vec<crate::engine::HistoryEntry>,
}

impl ConsoleView {
    fn new(engine: Arc<Engine>, tab: ConsoleTab, window: &mut Window, cx: &mut App) -> Self {
        let pool_cache = engine.load_pool();
        let history_cache = engine.load_history();
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        Self {
            engine, tab, focus_handle,
            pool_scroll: ScrollHandle::default(),
            hist_scroll: ScrollHandle::default(),
            dragging_bar: None,
            hover_pool_bar: false,
            hover_hist_bar: false,
            toast: String::new(), pool_cache, history_cache,
        }
    }

    fn refresh(&mut self) {
        self.pool_cache = self.engine.load_pool();
        self.history_cache = self.engine.load_history();
    }
}


impl ConsoleView {
    /// Build a compact Cool Abyss vertical scrollbar overlay at the right edge of a scroll area.
    /// `is_pool` distinguishes the pool scrollbar from history scrollbar.
    fn render_vbar(&mut self, handle: &ScrollHandle, id: &'static str, is_pool: bool, hovered: bool, cx: &mut Context<Self>) -> AnyElement {
        let max_off = f32::from(handle.max_offset().y).abs();
        let view_h = f32::from(handle.bounds().size.height);
        if max_off < 4.0 || view_h < 10.0 {
            return div().w(px(0.0)).into_any_element();
        }
        let content_h = view_h + max_off;
        let ratio = (view_h / content_h).clamp(0.08, 1.0);
        let thumb_h = (view_h * ratio).max(28.0);
        let travel = (view_h - thumb_h).max(1.0);
        let off_pos = f32::from(handle.offset().y).abs().min(max_off);
        let top = (off_pos / max_off) * travel;

        let h_track = handle.clone();
        let id_outer = id;
        div()
            .id(id_outer)
            .w(px(if hovered { 10.0 } else { 8.0 }))
            .h_full()
            .flex_shrink_0()
            .relative()
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _w, cx| {
                let local_y = f32::from(ev.position.y - h_track.bounds().origin.y);
                if local_y >= top && local_y <= top + thumb_h {
                    // Start thumb drag
                    this.dragging_bar = Some((is_pool, local_y - top, thumb_h, travel));
                } else {
                    // Track page jump
                    let page = view_h * 0.85;
                    let cur = f32::from(h_track.offset().y);
                    let next = if local_y < top { (cur + page).min(0.0) } else { (cur - page).max(-max_off) };
                    h_track.set_offset(point(px(0.0), px(next)));
                    this.dragging_bar = None;
                }
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(if hovered { 1.0 } else { 2.0 }))
                    .w(px(if hovered { 8.0 } else { 4.0 }))
                    .h(px(thumb_h))
                    .rounded(px(2.0))
                    .bg(if hovered { rgb(pal::ACCENT) } else { rgb(pal::BORDER_STRONG) })
            )
            .on_hover(cx.listener(move |this, h: &bool, _w, cx| {
                if is_pool { this.hover_pool_bar = *h; } else { this.hover_hist_bar = *h; }
                cx.notify();
            }))
            .into_any_element()
    }

    fn on_scrollbar_mouse_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((is_pool, grab_offset, thumb_h, travel)) = self.dragging_bar else { return; };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging_bar = None;
            cx.notify();
            return;
        }
        let handle = if is_pool { self.pool_scroll.clone() } else { self.hist_scroll.clone() };
        let b = handle.bounds();
        let local_y = f32::from(ev.position.y - b.origin.y) - grab_offset;
        let new_top = local_y.clamp(0.0, travel);
        let max_off = f32::from(handle.max_offset().y).abs();
        let ratio = if travel > 0.0 { new_top / travel } else { 0.0 };
        handle.set_offset(point(px(0.0), px(-(ratio * max_off))));
        cx.notify();
    }
}

fn sb_styles() -> ScrollbarStyles {
    ScrollbarStyles::default()
        .thumb(|t| t.bg(rgb(pal::BORDER_STRONG)).width(px(6.0)).inset(px(1.0)).radius(px(3.0)).min_length(px(36.0)))
        .thumb_hover(|t| t.bg(rgb(pal::ACCENT)).width(px(8.0)))
        .thumb_active(|t| t.bg(rgb(pal::ACCENT)).width(px(8.0)))
}

fn keycap(label: &str) -> impl IntoElement {
    div().px(px(6.0)).py(px(1.0)).rounded(px(R))
        .bg(rgb(pal::BG_ELEVATED)).border_1().border_color(rgb(pal::BORDER_SUBTLE))
        .text_xs().text_color(rgb(pal::TEXT_SECONDARY)).child(label.to_string())
}

fn cmd_button(id: impl Into<ElementId>, title: &str, sub: &str, right: &str, accent: bool) -> Stateful<Div> {
    div().id(id)
        .w_full().px(px(12.0)).py(px(9.0)).rounded(px(R))
        .cursor_pointer()
        .flex().flex_row().items_center().justify_between()
        .hover(|s| s.bg(rgb(pal::BG_HOVER)))
        .child(
            div().flex().flex_col().gap(px(2.0))
                .child(div().text_sm().text_color(if accent { rgb(pal::ACCENT) } else { rgb(pal::TEXT_PRIMARY) }).child(title.to_string()))
                .when(!sub.is_empty(), |d| d.child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).child(sub.to_string())))
        )
        .when(!right.is_empty(), |d| {
            let mut row = div().flex().flex_row().items_center().gap(px(4.0));
            for k in right.split(' ') { row = row.child(keycap(k)); }
            d.child(row)
        })
}

impl Render for ConsoleView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cur_tab = self.tab;
        let pool_sh = self.pool_scroll.clone();
        let hist_sh = self.hist_scroll.clone();
        let tab_item = |cx: &mut Context<Self>, id: &'static str, label: &str, t: ConsoleTab| {
            let active = cur_tab == t;
            div().id(id)
                .pb(px(9.0)).px(px(2.0)).cursor_pointer().text_sm()
                .text_color(if active { rgb(pal::ACCENT) } else { rgb(pal::TEXT_MUTED) })
                .border_b_2().border_color(if active { rgb(pal::ACCENT) } else { rgba(0x00000000) })
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _e, _w, cx| {
                    this.tab = t;
                    this.toast.clear();
                    cx.notify();
                }))
                .child(label.to_string())
        };

        let content: AnyElement = match cur_tab {
            ConsoleTab::General => {
                let auto_on = win::get_auto_start();
                let cur_wp = win::current_wallpaper();
                let cur_file = PathBuf::from(&cur_wp);
                let today = self.engine.today_str();
                let updated_today = self.history_cache.iter().any(|h| h.date == today);
                let pool_count = self.pool_cache.len();

                // Run actions locally (engine Arc) or via daemon signal so child process stays lightweight
                let run_on_eng = |eng: &Arc<Engine>, kind: &str| {
                    let eng = eng.clone();
                    let kind = kind.to_string();
                    std::thread::spawn(move || {
                        match kind.as_str() {
                            "update" => { let _ = eng.daily_update(true, None); }
                            "rand" => { let _ = eng.random_next(None); }
                            "refill" => { let _ = eng.refill_pool(16); }
                            _ => {}
                        }
                    });
                };

                let header_card = div()
                    .flex().flex_row().items_center().gap(px(16.0))
                    .p(px(12.0)).rounded(px(R)).bg(rgb(pal::BG_CARD)).border_1().border_color(rgb(pal::BORDER_SUBTLE))
                    .child(
                        div().w(px(168.0)).h(px(94.0)).rounded(px(R)).overflow_hidden().bg(rgb(pal::BG_BASE))
                            .child(if cur_file.exists() { img(cur_file.clone()).w_full().h_full().object_fit(ObjectFit::Cover).into_any_element() } else { div().size_full().into_any_element() })
                    )
                    .child(
                        div().flex().flex_col().gap(px(8.0)).flex_1()
                            .child(div().flex().flex_row().items_center().gap(px(8.0))
                                .child(div().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(if updated_today { rgb(pal::SUCCESS) } else { rgb(pal::ACCENT) }))
                                .child(div().text_sm().text_color(rgb(pal::TEXT_PRIMARY)).child(if updated_today { "今日已更新" } else { "今日待更新" }))
                            )
                            .child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).child(format!("{} 更新    本地缓存 {} 张", self.engine.cfg.daily_time, pool_count)))
                    );

                let toggle_row = div().id("row-autostart")
                    .w_full().px(px(12.0)).py(px(10.0)).rounded(px(R)).cursor_pointer()
                    .flex().flex_row().items_center().justify_between()
                    .hover(|s| s.bg(rgb(pal::BG_HOVER)))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _e, _w, cx| {
                        let mut c = config::load();
                        c.auto_start = !c.auto_start;
                        let _ = config::save(&c);
                        if let Ok(exe) = std::env::current_exe() {
                            // Ensure Run key points to tray mode (not console-window)
                            let exe_tray = exe.clone();
                            // set_auto_start stores "<exe>" tray command already
                            let _ = win::set_auto_start(c.auto_start, &exe_tray);
                        }
                        cx.notify();
                    }))
                    .child(div().text_sm().text_color(rgb(pal::TEXT_PRIMARY)).child("开机自启"))
                    .child(
                        div().w(px(30.0)).h(px(16.0)).rounded(px(3.0))
                            .bg(if auto_on { rgb(pal::ACCENT_SOFT) } else { rgb(pal::BG_ELEVATED) })
                            .border_1().border_color(if auto_on { rgb(pal::ACCENT) } else { rgb(pal::BORDER_STRONG) })
                            .relative()
                            .child(div().absolute().top(px(2.0)).left(px(if auto_on { 15.0 } else { 2.0 })).w(px(10.0)).h(px(10.0)).rounded(px(2.0)).bg(if auto_on { rgb(pal::ACCENT) } else { rgb(pal::TEXT_MUTED) }))
                    );

                div().flex().flex_col().gap(px(14.0)).px(px(24.0)).py(px(20.0)).size_full()
                    .child(header_card)
                    .child(
                        div().flex().flex_col().gap(px(2.0))
                            .child(cmd_button("row-preview", "大图预览", "", "Ctrl Alt W", true)
                                .on_mouse_down(MouseButton::Left, cx.listener(|_t, _e, _w, _cx| {
                                    // Spawn preview child directly
                                    if let Ok(exe) = std::env::current_exe() {
                                        let _ = std::process::Command::new(exe).arg("preview").spawn();
                                    }
                                })))
                            .child(cmd_button("row-update", "立即更新今日壁纸", "", "", false)
                                .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                    run_on_eng(&t.engine, "update");
                                    t.toast = "已开始下载新壁纸".into();
                                    cx.notify();
                                })))
                            .child(cmd_button("row-rand", "随机换一张", "", "", false)
                                .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                    run_on_eng(&t.engine, "rand");
                                    t.toast = "已切换壁纸".into();
                                    cx.notify();
                                })))
                            .child(cmd_button("row-refill", "补充本地图库", "", "", false)
                                .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                    run_on_eng(&t.engine, "refill");
                                    t.toast = "正在补充图库".into();
                                    cx.notify();
                                })))
                            .child(toggle_row)
                    )
                    .child(div().flex_1())
                    .child(
                        div().flex().flex_row().items_center().justify_between()
                            .child(
                                div().flex().flex_row().items_center().gap(px(5.0))
                                    .child(keycap("←")).child(keycap("→")).child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).ml(px(4.0)).child("预览"))
                                    .child(div().w(px(10.0)))
                                    .child(keycap("Enter")).child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).ml(px(4.0)).child("应用"))
                                    .child(div().w(px(10.0)))
                                    .child(keycap("Esc")).child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).ml(px(4.0)).child("关闭"))
                            )
                            .when(!self.toast.is_empty(), |d| d.child(div().text_xs().text_color(rgb(pal::ACCENT)).child(self.toast.clone())))
                    )
                    .into_any_element()
            }
            ConsoleTab::Pool => {
                self.refresh();
                let items = self.pool_cache.clone();
                let mut grid = div().flex().flex_row().flex_wrap().gap(px(10.0)).pr(px(14.0));
                for it in items.iter() {
                    let thumb = self.engine.ensure_thumb(it);
                    let path = self.engine.cache_dir().join(&it.file);
                    let is_anime = it.style == "anime";
                    let file_del = self.engine.cache_dir().join(&it.file);
                    let id_clone = it.id.clone();
                    grid = grid.child(
                        div().w(px(208.0)).h(px(132.0)).rounded(px(R)).overflow_hidden()
                            .bg(rgb(pal::BG_CARD)).border_1().border_color(rgb(pal::BORDER_SUBTLE)).relative()
                            .child(img(thumb).w_full().h_full().object_fit(ObjectFit::Cover))
                            .child(
                                div().absolute().bottom_0().left_0().right_0().h(px(28.0))
                                    .px(px(8.0)).bg(rgba(0x0d1116e8))
                                    .flex().flex_row().items_center().justify_between()
                                    .child(div().w(px(6.0)).h(px(6.0)).rounded(px(2.0)).bg(if is_anime { rgb(0xbc9fdf) } else { rgb(pal::ACCENT) }))
                                    .child(
                                        div().flex().flex_row().gap(px(6.0))
                                            .child(
                                                div().id(format!("pa-{}", id_clone)).px(px(8.0)).py(px(2.0)).rounded(px(3.0))
                                                    .cursor_pointer().text_xs().bg(rgb(pal::ACCENT_SOFT)).text_color(rgb(pal::ACCENT))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                                        let p = path.clone();
                                                        let st = if is_anime { Style::Anime } else { Style::Minimalism };
                                                        let eng = t.engine.clone();
                                                        std::thread::spawn(move || { let _ = eng.apply_local(&p, st); });
                                                        cx.notify();
                                                    })).child("应用")
                                            )
                                            .child(
                                                div().id(format!("pd-{}", id_clone)).px(px(5.0)).py(px(2.0)).rounded(px(3.0))
                                                    .cursor_pointer().bg(rgba(0xdf746b22))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                                        let _ = std::fs::remove_file(&file_del);
                                                        if let Some(pit) = t.pool_cache.iter().find(|p| p.id == id_clone).cloned() {
                                                            let _ = std::fs::remove_file(t.engine.ensure_thumb(&pit));
                                                        }
                                                        t.pool_cache.retain(|x| x.id != id_clone);
                                                        let _ = t.engine.save_pool(&t.pool_cache);
                                                        cx.notify();
                                                    })).child(icon_svg("trash", pal::ERROR, 12.0))
                                            )
                                    )
                            )
                    );
                }

                let count_lbl = items.len();
                div().flex().flex_col().gap(px(12.0)).px(px(24.0)).py(px(18.0)).size_full()
                    .child(
                        div().flex().flex_row().items_center().justify_between().pr(px(18.0))
                            .child(div().text_xs().text_color(rgb(pal::TEXT_MUTED)).child(format!("{} 张", count_lbl)))
                            .child(
                                div().id("pool-refill").px(px(10.0)).py(px(4.0)).rounded(px(R)).cursor_pointer()
                                    .bg(rgb(pal::BG_ELEVATED)).border_1().border_color(rgb(pal::BORDER_SUBTLE))
                                    .text_xs().text_color(rgb(pal::TEXT_PRIMARY)).hover(|s| s.bg(rgb(pal::BG_HOVER)))
                                    .on_mouse_down(MouseButton::Left, cx.listener(|t, _e, _w, _cx| {
                                        let eng = t.engine.clone();
                                        std::thread::spawn(move || { let _ = eng.refill_pool(16); });
                                    }))
                                    .child("补充新图")
                            )
                    )
                    .child(
                        div().flex_1().min_h(px(0.0)).flex().flex_row().items_stretch()
                            .child(
                                div().id("pool-scroll").flex_1().min_w(px(0.0)).h_full().overflow_y_scroll()
                                    .track_scroll(&self.pool_scroll)
                                    .child(grid)
                            )
                            .child(self.render_vbar(&pool_sh, "pool-vbar", true, self.hover_pool_bar || self.dragging_bar.map(|d| d.0) == Some(true), cx))
                    )
                    .into_any_element()
            }
            ConsoleTab::History => {
                self.refresh();
                let mut list = div().flex().flex_col().gap(px(2.0)).pr(px(14.0));
                for (hi, h) in self.history_cache.iter().rev().take(120).enumerate() {
                    let exists = PathBuf::from(&h.file).exists();
                    let file_clone = h.file.clone();
                    let style_c = Style::from_str(&h.style);
                    let fname = PathBuf::from(&h.file).file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
                    let row = div()
                        .flex().flex_row().items_center().justify_between()
                        .px(px(12.0)).py(px(8.0)).rounded(px(R))
                        .hover(|s| s.bg(rgb(pal::BG_HOVER)))
                        .child(
                            div().flex().flex_row().items_center().gap(px(14.0))
                                .child(div().w(px(82.0)).text_xs().text_color(rgb(pal::TEXT_MUTED)).child(h.date.clone()))
                                .child(div().w(px(40.0)).text_xs().text_color(if h.style == "anime" { rgb(0xbc9fdf) } else { rgb(pal::ACCENT) }).child(if h.style == "anime" { "动漫" } else { "极简" }))
                                .child(div().text_xs().text_color(rgb(pal::TEXT_SECONDARY)).child(fname))
                        )
                        .child(if exists {
                            div().id(format!("ha-{}", hi)).px(px(10.0)).py(px(2.0)).rounded(px(R))
                                .cursor_pointer().text_xs().bg(rgb(pal::BG_ELEVATED)).text_color(rgb(pal::TEXT_PRIMARY))
                                .hover(|s| s.bg(rgb(pal::ACCENT_SOFT)))
                                .on_mouse_down(MouseButton::Left, cx.listener(move |t, _e, _w, cx| {
                                    let fc = file_clone.clone();
                                    let st = style_c;
                                    let eng = t.engine.clone();
                                    std::thread::spawn(move || { let _ = eng.apply_local(&PathBuf::from(&fc), st); });
                                    cx.notify();
                                })).child("应用").into_any_element()
                        } else { div().into_any_element() });
                    list = list.child(row);
                }
                div().flex().flex_col().px(px(24.0)).py(px(16.0)).size_full()
                    .child(
                        div().flex_1().min_h(px(0.0)).flex().flex_row().items_stretch()
                            .child(
                                div().id("hist-scroll").flex_1().min_w(px(0.0)).h_full().overflow_y_scroll()
                                    .track_scroll(&self.hist_scroll)
                                    .child(list)
                            )
                            .child(self.render_vbar(&hist_sh, "hist-vbar", false, self.hover_hist_bar || self.dragging_bar.map(|d| d.0) == Some(false), cx))
                    )
                    .into_any_element()
            }
        };

        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .flex().flex_col()
            .bg(rgb(pal::BG_WINDOW))
            .text_color(rgb(pal::TEXT_PRIMARY))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _w, cx| this.on_scrollbar_mouse_move(ev, cx)))
            .on_scroll_wheel(cx.listener(|this, ev: &ScrollEvent, _w, cx| {
                // Allow wheel to work via default scroll when not dragging scrollbar
                let _ = ev;
            }))
            .child(
                div().flex().flex_row().gap(px(24.0)).px(px(24.0)).pt(px(14.0))
                    .border_b_1().border_color(rgb(pal::BORDER_SUBTLE))
                    .child(tab_item(cx, "t-gen", "概览", ConsoleTab::General))
                    .child(tab_item(cx, "t-pool", "图库", ConsoleTab::Pool))
                    .child(tab_item(cx, "t-hist", "记录", ConsoleTab::History))
            )
            .child(div().flex_1().min_h(px(0.0)).child(content))
    }
}
