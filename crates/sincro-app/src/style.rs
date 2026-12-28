//! Aparência do Sincro: cores, letras, desenhos e componentes usados por todas as telas.
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Id, Margin, Pos2, Rect, Response,
    RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextureHandle, Ui, Vec2, WidgetInfo,
    WidgetType, pos2, vec2,
};

pub const BG: Color32 = Color32::from_rgb(8, 7, 11);
pub const PANEL: Color32 = Color32::from_rgb(21, 18, 28);
pub const SURFACE: Color32 = Color32::from_rgb(42, 36, 56);
const SURFACE_HOVER: Color32 = Color32::from_rgb(56, 48, 74);
pub const PEACH: Color32 = Color32::from_rgb(255, 163, 131);
pub const LILAC: Color32 = Color32::from_rgb(199, 175, 255);
pub const MINT: Color32 = Color32::from_rgb(143, 220, 199);
pub const CREAM: Color32 = Color32::from_rgb(255, 246, 230);
pub const WARN: Color32 = Color32::from_rgb(255, 208, 138);
pub const DANGER: Color32 = Color32::from_rgb(255, 154, 168);
pub const INK: Color32 = Color32::from_rgb(28, 18, 48);
pub const TEXT: Color32 = Color32::from_rgb(255, 250, 242);
pub const MUTED: Color32 = Color32::from_rgb(184, 174, 202);

/// Posição de cada ícone em `icones.png` (8 colunas).
#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Home,
    Hash,
    Users,
    Gear,
    Plus,
    Ticket,
    Next,
    Close,
    Exit,
    Screen,
    Window,
    Mute,
    Sound,
    Minus,
    App,
    Copy,
    Check,
    Clock,
    Refresh,
    Edit,
    Trash,
    Full,
    Eye,
    Crown,
}

/// Posição de cada bichinho em `bichos.png`.
#[derive(Clone, Copy, PartialEq)]
pub enum Face {
    Cat,
    Ghost,
    Bear,
}

impl Face {
    pub fn nth(index: usize) -> Self {
        [Self::Cat, Self::Ghost, Self::Bear][index % 3]
    }

    /// O mesmo amigo recebe sempre o mesmo bichinho.
    pub fn of(id: &[u8; 16]) -> Self {
        Self::nth(id[0].into())
    }
}

#[derive(Clone)]
struct Art {
    icons: TextureHandle,
    faces: TextureHandle,
}

pub fn load_png(ctx: &egui::Context, name: &str, bytes: &[u8]) -> TextureHandle {
    let icon = eframe::icon_data::from_png_bytes(bytes).expect("PNG incorporado ao Sincro");
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
}

fn art(ctx: &egui::Context) -> Art {
    ctx.data(|d| d.get_temp(Id::NULL))
        .expect("style::apply roda antes da primeira tela")
}

pub fn title(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("heading".into()))
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(title(size))
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(bold(size))
}

pub fn muted(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).color(MUTED)
}

pub fn paint_icon(ui: &Ui, icon: Icon, center: Pos2, size: f32, color: Color32) {
    let i = icon as usize;
    let (x, y) = ((i % 8) as f32, (i / 8) as f32);
    let uv = Rect::from_min_max(pos2(x / 8., y / 3.), pos2((x + 1.) / 8., (y + 1.) / 3.));
    // O desenho ocupa 40 dos 48 px da célula.
    let rect = Rect::from_center_size(center, Vec2::splat(size * 1.2));
    ui.painter()
        .image(art(ui.ctx()).icons.id(), rect, uv, color);
}

pub fn paint_face(ui: &Ui, face: Face, rect: Rect) {
    let x = face as usize as f32;
    let uv = Rect::from_min_max(pos2(x / 3., 0.), pos2((x + 1.) / 3., 1.));
    ui.painter()
        .image(art(ui.ctx()).faces.id(), rect, uv, Color32::WHITE);
}

pub fn face(ui: &mut Ui, face: Face, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_face(ui, face, rect);
}

/// Texto em uma linha, cortado com reticências, alinhado à esquerda e centrado na altura.
pub fn paint_line(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    left: Pos2,
    width: f32,
) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.));
    let galley = ui.fonts(|f| f.layout_job(job));
    let size = galley.size();
    ui.painter()
        .galley(left - vec2(0., size.y / 2.), galley, color);
    size.x
}

fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font, TEXT).size().x)
}

fn shade(color: Color32, amount: f32) -> Color32 {
    let f = |c: u8| (f32::from(c) * amount) as u8;
    Color32::from_rgb(f(color.r()), f(color.g()), f(color.b()))
}

fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: u8) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(3.),
            CornerRadius::same(radius.saturating_add(3)),
            Stroke::new(2_f32, CREAM),
            StrokeKind::Middle,
        );
    }
}

fn describe(response: &Response, kind: WidgetType, enabled: bool, label: &str) {
    response.widget_info(|| WidgetInfo::labeled(kind, enabled, label));
}

#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    /// Ação principal, colorida e com relevo.
    Fill(Color32),
    Soft,
    Ghost,
    Danger,
}

/// Botão padrão. Com `label` vazio, mostra só o ícone e usa `hint` como nome.
pub fn button(ui: &mut Ui, look: Look, icon: Option<Icon>, label: &str, height: f32) -> Response {
    let font = bold(if height > 40. { 15.5 } else { 14.5 });
    let text_w = if label.is_empty() {
        0.
    } else {
        text_width(ui, label, font.clone())
    };
    let gap = if icon.is_some() && !label.is_empty() {
        8.
    } else {
        0.
    };
    let icon_w = if icon.is_some() { 19. } else { 0. };
    let content = icon_w + gap + text_w;
    let width = if label.is_empty() {
        height
    } else {
        content + if height > 40. { 40. } else { 28. }
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let enabled = ui.is_enabled();
    describe(&response, WidgetType::Button, enabled, label);
    let radius = (height * 0.35) as u8;
    let hover = response.hovered() && enabled;
    let pressed = response.is_pointer_button_down_on();
    let (fill, color, lip) = match look {
        Look::Fill(c) => (c, INK, Some(shade(c, 0.7))),
        Look::Soft => (
            if hover { SURFACE_HOVER } else { SURFACE },
            TEXT,
            Some(shade(SURFACE, 0.68)),
        ),
        Look::Ghost => (
            if hover { SURFACE } else { Color32::TRANSPARENT },
            if hover { TEXT } else { MUTED },
            None,
        ),
        Look::Danger => (
            if hover {
                Color32::from_rgb(82, 34, 48)
            } else {
                Color32::from_rgb(58, 26, 38)
            },
            DANGER,
            None,
        ),
    };
    // O egui já apaga o que está desativado. Aqui só sai a cor, para o texto seguir legível.
    let (fill, color, lip) = if enabled {
        (fill, color, lip)
    } else {
        (SURFACE, MUTED, None)
    };
    let mut face_rect = rect;
    if let Some(lip) = lip {
        let depth = if pressed { 1. } else { 3. };
        face_rect.max.y -= 3.;
        face_rect = face_rect.translate(vec2(0., 3. - depth));
        ui.painter()
            .rect_filled(face_rect.translate(vec2(0., depth)), radius, lip);
    }
    let fill = if matches!(look, Look::Fill(_)) && hover {
        fill.lerp_to_gamma(CREAM, 0.25)
    } else {
        fill
    };
    ui.painter().rect_filled(face_rect, radius, fill);
    let mut x = face_rect.center().x - content / 2.;
    if let Some(icon) = icon {
        paint_icon(
            ui,
            icon,
            pos2(x + icon_w / 2., face_rect.center().y),
            icon_w,
            color,
        );
        x += icon_w + gap;
    }
    if !label.is_empty() {
        let at = pos2(x, face_rect.center().y);
        paint_line(ui, label, font, color, at, text_w + 2.);
    }
    focus_ring(ui, &response, rect, radius);
    response
}

/// Botão só com ícone. `name` aparece ao passar o mouse e para leitores de tela.
pub fn icon_button(ui: &mut Ui, look: Look, icon: Icon, name: &str, size: f32) -> Response {
    let response = button(ui, look, Some(icon), "", size);
    describe(&response, WidgetType::Button, ui.is_enabled(), name);
    response.on_hover_text(name)
}

/// Botão com ícone que perde o texto quando falta espaço.
pub fn action(ui: &mut Ui, look: Look, icon: Icon, name: &str, wide: bool) -> Response {
    if wide {
        button(ui, look, Some(icon), name, 48.)
    } else {
        icon_button(ui, look, icon, name, 48.)
    }
}

/// Item do menu lateral de ícones.
pub fn rail_item(ui: &mut Ui, icon: Icon, name: &str, active: bool, badge: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(46.), Sense::click());
    describe(&response, WidgetType::Button, true, name);
    let fill = if active {
        PEACH
    } else if response.hovered() {
        SURFACE
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 15, fill);
    let color = if active { INK } else { MUTED };
    paint_icon(ui, icon, rect.center(), 21., color);
    if badge {
        ui.painter().circle(
            rect.right_top() + vec2(-9., 9.),
            6.,
            PEACH,
            Stroke::new(2_f32, BG),
        );
    }
    focus_ring(ui, &response, rect, 15);
    response.on_hover_text(name)
}

pub enum Lead {
    Face(Face),
    Tile(Icon, Color32),
}

/// Linha grande da tela inicial.
pub fn line(ui: &mut Ui, lead: Lead, name: &str, detail: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 88.), Sense::click());
    describe(&response, WidgetType::Button, true, name);
    let fill = if response.hovered() { SURFACE } else { PANEL };
    ui.painter().rect_filled(rect, 24, fill);
    // Na janela mínima, as duas colunas pedem um desenho mais apertado.
    let (pad, size, end) = if rect.width() < 330. {
        (14., 44., 24.)
    } else {
        (19., 54., 32.)
    };
    let art = Rect::from_center_size(
        pos2(rect.left() + pad + size / 2., rect.center().y),
        Vec2::splat(size),
    );
    match lead {
        Lead::Face(f) => paint_face(ui, f, art),
        Lead::Tile(icon, color) => {
            ui.painter().rect_filled(art, 17, color);
            paint_icon(ui, icon, art.center(), 25., INK);
        }
    }
    let left = art.right() + pad - 2.;
    let width = rect.right() - end - 16. - left;
    let y = rect.center().y;
    if detail.is_empty() {
        paint_line(ui, name, title(21.), TEXT, pos2(left, y), width);
    } else {
        paint_line(ui, name, title(20.5), TEXT, pos2(left, y - 11.), width);
        paint_line(
            ui,
            detail,
            FontId::proportional(15.),
            MUTED,
            pos2(left, y + 14.),
            width,
        );
    }
    paint_icon(ui, Icon::Next, pos2(rect.right() - end, y), 21., MUTED);
    focus_ring(ui, &response, rect, 24);
    response
}

/// Opção de um grupo em que só uma fica marcada.
pub fn option(
    ui: &mut Ui,
    size: Vec2,
    icon: Option<Icon>,
    name: &str,
    detail: &str,
    selected: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let label = format!("{name} {detail}");
        WidgetInfo::selected(WidgetType::RadioButton, true, selected, label)
    });
    let (fill, color, sub) = if selected {
        (MINT, INK, INK)
    } else if response.hovered() {
        (SURFACE_HOVER, TEXT, MUTED)
    } else {
        (SURFACE, TEXT, MUTED)
    };
    let mut body = rect;
    body.max.y -= 3.;
    if selected {
        body = body.translate(vec2(0., 3.));
    } else {
        ui.painter()
            .rect_filled(body.translate(vec2(0., 3.)), 14, shade(SURFACE, 0.68));
    }
    ui.painter().rect_filled(body, 14, fill);
    let rows = [
        icon.map(|_| 22.),
        Some(19.),
        (!detail.is_empty()).then_some(16.),
    ];
    let mut y = body.center().y - rows.iter().flatten().sum::<f32>() / 2.;
    if let Some(icon) = icon {
        paint_icon(ui, icon, pos2(body.center().x, y + 10.), 18., color);
        y += 22.;
    }
    let mut centered = |text: &str, font: FontId, color, height: f32| {
        let room = body.width() - 12.;
        let w = text_width(ui, text, font.clone()).min(room);
        let at = pos2(body.center().x - w / 2., y + height / 2.);
        paint_line(ui, text, font, color, at, room);
        y += height;
    };
    centered(name, bold(14.5), color, 19.);
    if !detail.is_empty() {
        centered(detail, FontId::proportional(12.5), sub, 16.);
    }
    focus_ring(ui, &response, rect, 14);
    response
}

/// Alternador de abas. Devolve o índice clicado.
pub fn tabs(
    ui: &mut Ui,
    width: f32,
    items: &[(Option<Icon>, &str)],
    active: usize,
) -> Option<usize> {
    let mut clicked = None;
    let (rect, _) = ui.allocate_exact_size(vec2(width, 44.), Sense::hover());
    ui.painter().rect_filled(rect, 16, BG);
    let w = (rect.width() - 8.) / items.len() as f32;
    for (i, (icon, name)) in items.iter().enumerate() {
        let min = rect.min + vec2(4. + w * i as f32, 4.);
        let r = Rect::from_min_size(min, vec2(w, 36.));
        let response = ui.interact(r, ui.id().with(("aba", *name)), Sense::click());
        let selected = i == active;
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, *name)
        });
        if selected {
            ui.painter().rect_filled(r, 12, MINT);
        }
        let color = match (selected, response.hovered()) {
            (true, _) => INK,
            (_, true) => TEXT,
            _ => MUTED,
        };
        let text_w = text_width(ui, name, bold(14.5)).min(r.width() - 8.);
        let icon = icon.filter(|_| r.width() > text_w + 40.);
        let lead = if icon.is_some() { 25. } else { 0. };
        let x = r.center().x - (text_w + lead) / 2.;
        if let Some(icon) = icon {
            paint_icon(ui, icon, pos2(x + 8., r.center().y), 16., color);
        }
        let at = pos2(x + lead, r.center().y);
        paint_line(ui, name, bold(14.5), color, at, r.width() - 6.);
        focus_ring(ui, &response, r, 12);
        if response.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

pub fn check(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let font = FontId::proportional(15.);
    let galley = ui.fonts(|f| {
        let room = (ui.available_width() - 32.).max(80.);
        f.layout(label.to_owned(), font, TEXT, room)
    });
    let size = vec2(32. + galley.size().x, galley.size().y.max(28.));
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, *value, label));
    let mark = Rect::from_center_size(pos2(rect.left() + 11., rect.center().y), Vec2::splat(21.));
    if *value {
        ui.painter().rect_filled(mark, 7, PEACH);
        paint_icon(ui, Icon::Check, mark.center(), 15., INK);
    } else {
        let edge = Color32::from_rgb(141, 123, 184);
        ui.painter()
            .rect(mark, 7, BG, Stroke::new(1.5_f32, edge), StrokeKind::Inside);
    }
    let at = pos2(rect.left() + 32., rect.center().y - galley.size().y / 2.);
    ui.painter().galley(at, galley, TEXT);
    focus_ring(ui, &response, rect, 7);
    response
}

pub fn field<'a>(text: &'a mut dyn egui::TextBuffer, hint: &str) -> TextEdit<'a> {
    TextEdit::singleline(text)
        .hint_text(RichText::new(hint).color(MUTED))
        .font(FontId::proportional(16.))
        .margin(Margin::symmetric(14, 12))
        .background_color(BG)
        .desired_width(f32::INFINITY)
}

/// Campo principal da janelinha, que já abre pronto para digitar.
pub fn first_field(ui: &mut Ui, text: &mut dyn egui::TextBuffer, hint: &str) {
    let response = ui.add(field(text, hint));
    if ui.memory(|m| m.focused().is_none()) {
        response.request_focus();
    }
}

/// Campo para colar um código longo.
pub fn code_field(ui: &mut Ui, text: &mut dyn egui::TextBuffer, rows: usize) -> Response {
    ui.add(
        TextEdit::multiline(text)
            .font(FontId::monospace(12.5))
            .margin(Margin::symmetric(14, 11))
            .background_color(BG)
            .desired_rows(rows)
            .desired_width(f32::INFINITY),
    )
}

/// Caixa de informação com contorno colorido.
pub fn info(ui: &mut Ui, color: Color32, content: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(BG)
        .stroke(Stroke::new(1_f32, color))
        .corner_radius(14)
        .inner_margin(Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.;
            content(ui);
        });
}

/// Linha de formulário: nome do campo de um lado, preenchimento do outro.
pub fn row(ui: &mut Ui, label: &str, note: &str, content: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 18.;
        ui.allocate_ui_with_layout(
            vec2(128., 0.),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(128.);
                ui.spacing_mut().item_spacing.y = 2.;
                ui.add_space(9.);
                ui.label(strong(label, 15.));
                if !note.is_empty() {
                    ui.label(muted(note, 13.));
                }
            },
        );
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.set_width(ui.available_width());
            content(ui);
        });
    });
    ui.add_space(15.);
}

pub struct Dialog<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub color: Color32,
    pub faces: &'a [Face],
    pub cancel: &'a str,
    /// Texto do botão principal e se ele pode ser clicado.
    pub action: Option<(&'a str, bool)>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reply {
    Stay,
    /// A pessoa cancelou, usou o X, Esc ou clicou fora.
    Close,
    Confirm,
}

impl Dialog<'_> {
    pub fn show(self, ctx: &egui::Context, body: impl FnOnce(&mut Ui)) -> Reply {
        const PEEK: f32 = 56.;
        const HEADER: f32 = 84.;
        let screen = ctx.screen_rect();
        let width = (screen.width() - 32.).min(640.);
        let mut reply = Reply::Stay;
        let id = Id::new(self.id);
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, vec2(0., PEEK / 2.)))
            .backdrop_color(Color32::from_rgba_unmultiplied(4, 3, 7, 200))
            .frame(Frame::NONE.fill(PANEL).corner_radius(28))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 0.;
                let (head, _) = ui.allocate_exact_size(vec2(width, HEADER), Sense::hover());
                for (i, f) in self.faces.iter().enumerate() {
                    let min = head.min + vec2(26. + 64. * i as f32, -PEEK);
                    paint_face(ui, *f, Rect::from_min_size(min, Vec2::splat(78.)));
                }
                let top = CornerRadius {
                    nw: 28,
                    ne: 28,
                    sw: 0,
                    se: 0,
                };
                ui.painter().rect_filled(head, top, self.color);
                let left = head.left() + 28.;
                let room = width - 110.;
                let y = head.center().y;
                paint_line(ui, self.title, title(27.), INK, pos2(left, y - 11.), room);
                paint_line(ui, self.detail, bold(15.), INK, pos2(left, y + 18.), room);
                let x = Rect::from_center_size(pos2(head.right() - 41., y), Vec2::splat(42.));
                let shut = ui.interact(x, id.with("fechar"), Sense::click());
                describe(&shut, WidgetType::Button, true, "Fechar");
                let fill = if shut.hovered() {
                    Color32::WHITE
                } else {
                    CREAM
                };
                ui.painter().rect_filled(x, 14, fill);
                paint_icon(ui, Icon::Close, x.center(), 20., INK);
                focus_ring(ui, &shut, x, 14);
                if shut.clicked() {
                    reply = Reply::Close;
                }
                let margin = Margin {
                    left: 28,
                    right: 28,
                    top: 20,
                    bottom: 22,
                };
                Frame::NONE.inner_margin(margin).show(ui, |ui| {
                    let max = (screen.height() - HEADER - PEEK - 130.).max(120.);
                    ScrollArea::vertical()
                        .id_salt((self.id, "corpo"))
                        .max_height(max)
                        .auto_shrink([false, true])
                        .show(ui, body);
                    ui.add_space(8.);
                    let size = vec2(ui.available_width(), 48.);
                    let layout = egui::Layout::right_to_left(egui::Align::Center);
                    ui.allocate_ui_with_layout(size, layout, |ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        if let Some((label, ready)) = self.action {
                            let confirm = ui.add_enabled_ui(ready, |ui| {
                                button(ui, Look::Fill(self.color), None, label, 48.).clicked()
                            });
                            if confirm.inner {
                                reply = Reply::Confirm;
                            }
                        }
                        if button(ui, Look::Ghost, None, self.cancel, 44.).clicked() {
                            reply = Reply::Close;
                        }
                    });
                });
            });
        if reply == Reply::Stay && modal.should_close() {
            reply = Reply::Close;
        }
        reply
    }
}

/// Largura dos menus de contexto.
pub const MENU: f32 = 236.;

/// Item de menu de contexto.
pub fn menu_item(ui: &mut Ui, icon: Icon, label: &str, color: Color32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(MENU, 38.), Sense::click());
    describe(&response, WidgetType::Button, true, label);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 11, SURFACE);
    }
    let y = rect.center().y;
    paint_icon(ui, icon, pos2(rect.left() + 20., y), 18., color);
    let at = pos2(rect.left() + 40., y);
    paint_line(ui, label, bold(14.5), color, at, MENU - 45.);
    let clicked = response.clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Linha de sala na lateral. O espaço à direita fica livre para o menu quando `menu` é verdadeiro.
pub fn room(
    ui: &mut Ui,
    name: &str,
    icon: Icon,
    count: usize,
    active: bool,
    menu: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.), Sense::click());
    response.widget_info(|| {
        let label = format!("{name}, {count} na sala");
        WidgetInfo::selected(WidgetType::SelectableLabel, true, active, label)
    });
    let fill = if active {
        MINT
    } else if response.hovered() {
        PANEL
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 14, fill);
    let color = if active { INK } else { TEXT };
    let y = rect.center().y;
    paint_icon(ui, icon, pos2(rect.left() + 20., y), 16., color);
    let mut right = rect.right() - if menu { 42. } else { 14. };
    if count > 0 {
        let text = count.to_string();
        right -= text_width(ui, &text, bold(14.));
        paint_line(ui, &text, bold(14.), color, pos2(right, y), 40.);
        right -= 12.;
        paint_icon(ui, Icon::Users, pos2(right, y), 15., color);
        right -= 14.;
    }
    let left = rect.left() + 38.;
    paint_line(ui, name, bold(15.5), color, pos2(left, y), right - left);
    focus_ring(ui, &response, rect, 14);
    response
}

/// Pessoa com bichinho, nome e situação.
pub fn person(
    ui: &mut Ui,
    f: Face,
    name: &str,
    status: &str,
    color: Color32,
    live: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 50.), Sense::click());
    describe(
        &response,
        WidgetType::Button,
        true,
        &format!("{name}, {status}"),
    );
    if response.hovered() {
        ui.painter().rect_filled(rect, 14, PANEL);
    }
    let y = rect.center().y;
    let art = Rect::from_center_size(pos2(rect.left() + 29., y), Vec2::splat(42.));
    paint_face(ui, f, art);
    let left = art.right() + 11.;
    let mut right = rect.right() - 4.;
    if live {
        let w = text_width(ui, "AO VIVO", bold(11.)) + 14.;
        right -= w;
        let tag = Rect::from_min_size(pos2(right, y - 10.), vec2(w, 20.));
        ui.painter().rect_filled(tag, 8, PEACH);
        paint_line(ui, "AO VIVO", bold(11.), INK, pos2(right + 7., y), w);
        right -= 6.;
    }
    paint_line(ui, name, bold(15.5), TEXT, pos2(left, y - 9.), right - left);
    paint_line(
        ui,
        status,
        FontId::proportional(13.5),
        color,
        pos2(left, y + 10.),
        right - left,
    );
    focus_ring(ui, &response, rect, 14);
    response
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        (
            "baloo",
            include_bytes!("../assets/fontes/Baloo2-Bold.ttf").as_slice(),
        ),
        (
            "nunito",
            include_bytes!("../assets/fontes/Nunito-Medium.ttf"),
        ),
        (
            "nunito-bold",
            include_bytes!("../assets/fontes/Nunito-Bold.ttf"),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), egui::FontData::from_static(bytes).into());
    }
    // As letras padrão ficam como reserva para símbolos que faltarem.
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    for (family, name) in [
        (FontFamily::Proportional, "nunito"),
        (FontFamily::Name("bold".into()), "nunito-bold"),
        (FontFamily::Name("heading".into()), "baloo"),
    ] {
        let mut list = fallback.clone();
        list.insert(0, name.into());
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);

    let art = Art {
        icons: load_png(ctx, "icones", include_bytes!("../assets/icones.png")),
        faces: load_png(ctx, "bichos", include_bytes!("../assets/bichos.png")),
    };
    ctx.data_mut(|d| d.insert_temp(Id::NULL, art));

    let mut style = (*ctx.style()).clone();
    let v = &mut style.visuals;
    *v = egui::Visuals::dark();
    v.window_fill = PANEL;
    v.panel_fill = BG;
    v.faint_bg_color = SURFACE;
    v.extreme_bg_color = BG;
    v.selection.bg_fill = Color32::from_rgb(110, 72, 92);
    v.selection.stroke = Stroke::new(2_f32, PEACH);
    v.window_corner_radius = CornerRadius::same(18);
    v.menu_corner_radius = CornerRadius::same(18);
    v.window_stroke = Stroke::new(1_f32, SURFACE);
    v.slider_trailing_fill = true;
    for (w, fill) in [
        (&mut v.widgets.noninteractive, PANEL),
        (&mut v.widgets.inactive, SURFACE),
        (&mut v.widgets.hovered, SURFACE_HOVER),
        (&mut v.widgets.active, SURFACE_HOVER),
        (&mut v.widgets.open, SURFACE),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::NONE;
        w.fg_stroke = Stroke::new(1_f32, TEXT);
        w.corner_radius = CornerRadius::same(14);
        w.expansion = 0.;
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, SURFACE);
    v.widgets.hovered.bg_stroke = Stroke::new(1_f32, MUTED);
    style.spacing.item_spacing = vec2(8., 6.);
    style.spacing.button_padding = vec2(12., 8.);
    // Alça sempre visível quando há mais conteúdo para rolar.
    style.spacing.scroll.foreground_color = false;
    style.spacing.scroll.dormant_handle_opacity = 0.8;
    style.spacing.scroll.floating_width = 4.;
    style.spacing.scroll.floating_allocated_width = 12.;
    style.spacing.menu_margin = Margin::same(8);
    for (kind, font) in [
        (egui::TextStyle::Body, FontId::proportional(15.)),
        (egui::TextStyle::Button, bold(15.)),
    ] {
        style.text_styles.insert(kind, font);
    }
    ctx.set_style(style);
}

pub fn window_buttons(ui: &mut Ui, cursor: Option<[f32; 2]>) {
    use egui::ViewportCommand::{Close, Maximized, Minimized};
    use sincro_win::window::{BUTTON, INSET};
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let zoom = if maximized { "Restaurar" } else { "Maximizar" };
    let row = ui.max_rect();
    for (i, (name, cmd)) in [
        ("Fechar", Close),
        (zoom, Maximized(!maximized)),
        ("Minimizar", Minimized(true)),
    ]
    .into_iter()
    .enumerate()
    {
        let center = pos2(
            row.right() - INSET - BUTTON * (i as f32 + 0.5),
            row.center().y,
        );
        let rect = Rect::from_center_size(center, vec2(BUTTON, 36.));
        let response = ui.interact(rect, ui.id().with(name), Sense::click());
        describe(&response, WidgetType::Button, true, name);
        focus_ring(ui, &response, rect, 8);
        let hover = cursor.is_some_and(|[x, y]| {
            x >= rect.left() && x < rect.right() && y >= rect.top() && y < rect.bottom()
        });
        let fill = if i == 0 {
            Color32::from_rgb(198, 47, 67)
        } else {
            SURFACE_HOVER
        };
        let painter = ui.painter();
        if hover {
            painter.rect_filled(rect.shrink2(vec2(2., 0.)), 9, fill);
        }
        let stroke = Stroke::new(1.5_f32, if hover { TEXT } else { MUTED });
        match i {
            0 => {
                for y in [-5., 5.] {
                    let d = vec2(5., y);
                    painter.line_segment([center - d, center + d], stroke);
                }
            }
            1 => {
                let offset = if maximized {
                    vec2(1.5, -1.5)
                } else {
                    Vec2::ZERO
                };
                let square = Rect::from_center_size(
                    center - offset,
                    Vec2::splat(if maximized { 9. } else { 11. }),
                );
                if maximized {
                    let back = square.translate(offset * 2.);
                    painter.line(
                        vec![
                            pos2(square.left() + 3., square.top()),
                            back.left_top(),
                            back.right_top(),
                            back.right_bottom(),
                            pos2(square.right(), back.bottom()),
                        ],
                        stroke,
                    );
                }
                painter.rect_stroke(square, 2, stroke, StrokeKind::Middle);
            }
            _ => {
                painter.hline(center.x - 6.0..=center.x + 6., center.y, stroke);
            }
        }
        if response.clicked() {
            ui.ctx().send_viewport_cmd(cmd);
        }
        response.on_hover_text(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_cursor_highlights_restore_without_egui_pointer_events() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .maximized = Some(true);
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let row = ui.max_rect();
                window_buttons(ui, Some([row.right() - 78., row.center().y]));
            });
        });
        assert!(output.shapes.iter().any(|s| matches!(
            &s.shape, egui::Shape::Rect(r) if r.fill == SURFACE_HOVER
        )));
    }

    #[test]
    fn letters_and_drawings_load_and_icons_fit_the_sheet() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            for font in [title(20.), bold(15.), FontId::proportional(15.)] {
                assert!(ctx.fonts(|f| f.has_glyphs(&font, "Olá, ação × … · “você”")));
            }
        });
        let art = art(&ctx);
        assert_eq!(art.icons.size(), [384, 144]);
        assert_eq!(art.faces.size(), [384, 128]);
        assert!((Icon::Crown as usize) < 24);
    }
}
