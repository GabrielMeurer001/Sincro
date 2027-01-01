use crate::runtime::{AppController, JoinStatus};
use crate::style::{
    self, Dialog, Face, Icon, Lead, Look, Reply, button, check, field, heading, icon_button, info,
    menu_item, muted, option, row, strong, tabs,
};
use crate::video_view::VideoView;
use egui::{
    Align, Color32, Frame, Label, Layout, Margin, RichText, ScrollArea, Stroke, Vec2, vec2,
};
use sincro_core::{AppPhase, AppSettings, PeerStatus, ViewPhase};
use sincro_protocol::{InviteRoute, InviteToken, PeerId, RoomId, RoomKind, VideoPreset};
use sincro_win::{SourceKind, VpnState};
use std::time::Duration;

const PRESETS: [VideoPreset; 4] = [
    VideoPreset::Economico,
    VideoPreset::Leve,
    VideoPreset::Padrao,
    VideoPreset::Fluido,
];

#[derive(Clone, Copy, PartialEq)]
enum SoundMode {
    Off,
    Computer,
    Except,
    Only,
}

#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Create,
    Join,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Profile,
    Network,
    Diagnostics,
}

pub struct SincroApp {
    logo: egui::TextureHandle,
    landscape: Option<egui::TextureHandle>,
    ctrl: AppController,
    updater: crate::update::Updater,
    video_view: VideoView,
    fullscreen: bool,

    // Onboarding / dialogs state
    onboarding_nick: String,
    onboarding_group_name: String,
    onboarding_invite_text: String,
    entry: Option<Entry>,
    last_link_check: Option<std::time::Instant>,
    delete_group: Option<(sincro_protocol::GroupId, bool)>,

    /// Ajustes como estavam ao abrir a janela, para desfazer no "Cancelar".
    settings_before: Option<AppSettings>,
    settings_tab: Tab,
    show_invite_modal: bool,
    show_share_modal: bool,
    new_room: Option<RoomKind>,
    rename_room_target: Option<(RoomId, String)>,

    new_room_name: String,
    manual_ip_input: String,
    selected_source_idx: usize,
    share_preset: VideoPreset,
    sound_mode: SoundMode,
    source_kind: SourceKind,
    applications: Vec<sincro_win::audio::Application>,
    audio_app: Option<sincro_win::audio::Application>,
    search_app: String,
    radmin_path_input: String,
    new_internet: bool,
    edit_internet: bool,
    report: Option<crate::diagnostics::Report>,
}

impl SincroApp {
    fn video_active(&self) -> bool {
        self.ctrl.core.currently_viewing_stream().is_some()
            || (self.ctrl.local_preview_enabled && self.ctrl.core.active_local_stream().is_some())
    }

    pub fn new(cc: &eframe::CreationContext<'_>, ctrl: AppController) -> Self {
        style::apply(&cc.egui_ctx);
        sincro_win::window::round_corners(cc);
        let _ = ctrl.video_slot.repaint.set(cc.egui_ctx.clone());
        let onboarding_nick = ctrl.settings.nickname.clone();
        let share_preset = ctrl.settings.default_preset;
        let radmin_path_input = ctrl.settings.radmin_custom_path.clone().unwrap_or_default();
        Self {
            ctrl,
            updater: crate::update::Updater::new(),
            video_view: VideoView::default(),
            fullscreen: false,
            onboarding_nick,
            onboarding_group_name: String::new(),
            onboarding_invite_text: String::new(),
            entry: None,
            last_link_check: None,
            delete_group: None,
            logo: style::load_png(
                &cc.egui_ctx,
                "logo",
                include_bytes!("../assets/eclipse.png"),
            ),
            landscape: None,
            settings_before: None,
            settings_tab: Tab::Profile,
            show_invite_modal: false,
            show_share_modal: false,
            new_room: None,
            rename_room_target: None,
            new_room_name: String::new(),
            manual_ip_input: String::new(),
            selected_source_idx: 0,
            share_preset,
            sound_mode: SoundMode::Off,
            source_kind: SourceKind::Monitor,
            applications: Vec::new(),
            audio_app: None,
            search_app: String::new(),
            radmin_path_input,
            new_internet: false,
            edit_internet: false,
            report: None,
        }
    }

    /// Você é sempre o urso. Cada amigo recebe um bichinho fixo pelo código dele.
    fn face_of(&self, id: PeerId) -> Face {
        if id == self.ctrl.core.local_peer_id {
            Face::Bear
        } else {
            Face::of(&id.0)
        }
    }

    fn vpn_ready(&self) -> bool {
        matches!(
            self.ctrl.vpn_state,
            VpnState::PeerConnected | VpnState::AdapterReady
        )
    }

    fn open_settings(&mut self, tab: Tab) {
        self.settings_before = Some(self.ctrl.settings.clone());
        self.settings_tab = tab;
        self.edit_internet = self.ctrl.internet;
        self.report = None;
    }

    fn go_home(&mut self) {
        self.ctrl.home();
        self.reset_group_ui();
    }

    fn reset_group_ui(&mut self) {
        self.video_view.clear();
        self.show_invite_modal = false;
        self.show_share_modal = false;
        self.new_room = None;
        self.rename_room_target = None;
        self.onboarding_invite_text.clear();
        self.onboarding_nick = self.ctrl.settings.nickname.clone();
    }

    fn render_rail(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("trilho")
            .exact_width(78.)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(style::BG).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 6,
                bottom: 20,
            }))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.;
                    let in_group = self.ctrl.core.manifest.is_some();
                    let home = if in_group {
                        "Início: encerra a transmissão e volta aos seus grupos"
                    } else {
                        "Início"
                    };
                    if style::rail_item(ui, Icon::Home, home, !in_group, false).clicked()
                        && in_group
                    {
                        self.go_home();
                    }
                    if in_group {
                        style::rail_item(ui, Icon::Hash, "Salas", true, false);
                        if style::rail_item(ui, Icon::Users, "Convite e membros", false, false)
                            .clicked()
                        {
                            self.show_invite_modal = true;
                        }
                    }
                    ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                        let warn = in_group && !self.ctrl.network_started();
                        if style::rail_item(ui, Icon::Gear, "Configurações", false, warn).clicked()
                        {
                            self.open_settings(Tab::Profile);
                        }
                    });
                });
            });
    }

    fn vpn_status(&mut self, ui: &mut egui::Ui) {
        let (label, color) =
            if self.ctrl.core.manifest.is_none() && self.ctrl.pending_invite_sent.is_none() {
                ("Rede", style::MUTED)
            } else if self.ctrl.internet {
                if self.ctrl.network_started() {
                    ("•  Internet", style::MINT)
                } else {
                    ("•  Sem rede", style::WARN)
                }
            } else if self.vpn_ready() && self.ctrl.network_started() {
                ("•  VPN ativa", style::MINT)
            } else {
                ("•  Verificar VPN", style::WARN)
            };
        let text = strong(label, 14.5).color(color);
        if ui
            .add(egui::Button::new(text).frame(false))
            .on_hover_text(self.ctrl.network_status())
            .clicked()
        {
            self.ctrl.refresh_vpn();
            self.open_settings(Tab::Network);
        }
    }

    fn config_warning(&mut self, ui: &mut egui::Ui) {
        let Some(warn) = self.ctrl.config_warning.clone() else {
            return;
        };
        info(ui, style::WARN, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, Look::Ghost, Icon::Close, "Fechar aviso", 30.).clicked() {
                        self.ctrl.config_warning = None;
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(RichText::new(warn).color(style::WARN));
                    });
                })
            });
        });
        ui.add_space(12.);
    }

    fn render_onboarding(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("inicio_rodape")
            .show_separator_line(false)
            .frame(
                Frame::NONE
                    .fill(style::BG)
                    .inner_margin(Margin::symmetric(30, 20)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let text = "Conecte pela internet ou VPN. A captura só começa com sua confirmação.";
                        ui.add(Label::new(muted(text, 14.5)).truncate());
                    });
                });
            });
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(style::BG).inner_margin(Margin {
                left: 30,
                right: 30,
                top: 12,
                bottom: 0,
            }))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.onboarding_content(ui));
            });
        self.delete_group_dialog(ctx);
    }

    fn onboarding_content(&mut self, ui: &mut egui::Ui) {
        let nick = self.ctrl.core.local_nickname.trim().to_string();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 20.;
            style::face(ui, Face::Bear, 80.);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                ui.add(Label::new(heading(format!("Oi, {nick}!"), 42.)).truncate());
                let edit = strong("Editar perfil", 15.).color(style::PEACH).underline();
                if ui.add(egui::Button::new(edit).frame(false)).clicked() {
                    self.open_settings(Tab::Profile);
                }
            });
        });
        ui.add_space(30.);
        self.config_warning(ui);
        if let Some(invite) = &self.ctrl.pending_invite_sent {
            let group = invite.group_name.clone();
            let status = self.ctrl.join_status;
            info(ui, style::LILAC, |ui| {
                ui.add(Label::new(strong(&group, 17.)).truncate());
                ui.label(muted(
                    match status {
                        JoinStatus::Connecting => "Conectando ao PC do dono…",
                        JoinStatus::Queued => "Conexão aberta. Pedido na fila de envio…",
                        JoinStatus::Sent => {
                            "Pedido enviado. Aguardando confirmação de recebimento…"
                        }
                        JoinStatus::Received => "O dono recebeu o pedido. Aguarde a aprovação.",
                        JoinStatus::Failed => self.ctrl.join_error,
                    },
                    15.,
                ));
                ui.horizontal_wrapped(|ui| {
                    if status == JoinStatus::Failed
                        && button(
                            ui,
                            Look::Fill(style::MINT),
                            Some(Icon::Refresh),
                            "Tentar de novo",
                            40.,
                        )
                        .clicked()
                    {
                        self.ctrl.retry_join();
                    }
                    if button(ui, Look::Soft, None, "Ver diagnóstico", 40.).clicked() {
                        self.open_settings(Tab::Diagnostics);
                    }
                    if button(ui, Look::Soft, None, "Cancelar pedido", 40.).clicked() {
                        self.ctrl.home();
                    }
                });
            });
            return;
        }
        ui.spacing_mut().item_spacing = vec2(28., 12.);
        if ui.available_width() < 560. {
            self.saved_groups(ui);
            ui.add_space(14.);
            self.add_group(ui);
        } else {
            ui.columns(2, |cols| {
                self.saved_groups(&mut cols[0]);
                self.add_group(&mut cols[1]);
            });
        }
    }

    fn saved_groups(&mut self, ui: &mut egui::Ui) {
        ui.label(strong("Seus grupos", 16.).color(style::MUTED));
        let mut selected = None;
        for (idx, group) in self.ctrl.saved_groups.iter().enumerate() {
            let face = Face::nth(idx);
            let members = match group.body.members.len() {
                1 => "Só você".to_owned(),
                count => format!("{count} membros"),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                let mode = if self
                    .ctrl
                    .settings
                    .internet_groups
                    .contains(&group.body.group_id)
                {
                    "Internet"
                } else {
                    "VPN"
                };
                let members = format!("{members} · {mode}");
                ui.allocate_ui(vec2(ui.available_width() - 48., 88.), |ui| {
                    if style::line(ui, Lead::Face(face), &group.body.group_name, &members).clicked()
                    {
                        selected = Some(idx);
                    }
                });
                let hint = format!("Apagar “{}” · {members}", group.body.group_name);
                if icon_button(ui, Look::Ghost, Icon::Trash, &hint, 40.).clicked() {
                    self.delete_group = Some((group.body.group_id, false));
                }
            });
        }
        if self.ctrl.saved_groups.is_empty() {
            Frame::NONE
                .fill(style::PANEL)
                .corner_radius(24)
                .inner_margin(24)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(strong("Nenhum grupo por aqui", 17.));
                    ui.label(muted("Crie um ou use um convite.", 15.));
                });
        }
        if let Some(idx) = selected {
            self.ctrl.open_saved(idx);
        }
    }

    fn delete_group_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, mut everyone)) = self.delete_group else {
            return;
        };
        let Some((idx, group)) = self
            .ctrl
            .saved_groups
            .iter()
            .enumerate()
            .find(|(_, g)| g.body.group_id == id)
        else {
            self.delete_group = None;
            return;
        };
        let owner = group.body.owner_id == self.ctrl.core.local_peer_id;
        let confirmed_scope = everyone;
        let reply = Dialog {
            id: "apagar_grupo",
            title: if everyone { "Encerrar para todos?" } else { "Apagar deste PC?" },
            detail: "Confira o grupo antes de confirmar.",
            color: style::DANGER,
            faces: &[Face::nth(idx)],
            cancel: "Cancelar",
            action: Some((if everyone { "Encerrar para todos" } else { "Apagar deste PC" }, true)),
        }.show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.;
            ui.label(strong(&group.body.group_name, 20.));
            let names = group.body.members.iter().map(|m| m.nickname.as_str()).collect::<Vec<_>>().join(", ");
            ui.label(muted(names, 15.));
            ui.label(muted(format!("ID do grupo · {id}"), 13.));
            if owner {
                check(ui, &mut everyone, "Encerrar o grupo para todos os membros");
            }
            let warning = if everyone {
                "Esta ação é definitiva. O grupo sairá dos outros PCs quando se reconectarem no mesmo modo. Mantenha o Sincro aberto para entregar o aviso."
            } else if owner {
                "Os outros PCs mantêm suas cópias. Você perderá a administração deste grupo neste PC."
            } else {
                "Seus amigos mantêm o grupo. Para voltar, use um convite do dono."
            };
            ui.label(muted(warning, 15.).color(style::WARN));
        });
        self.delete_group = (reply == Reply::Stay).then_some((id, everyone));
        if reply == Reply::Confirm && confirmed_scope == everyone {
            self.ctrl.delete_saved(id, everyone);
        }
    }

    fn add_group(&mut self, ui: &mut egui::Ui) {
        ui.label(strong("Adicionar grupo", 16.).color(style::MUTED));
        let create = Lead::Tile(Icon::Plus, style::PEACH);
        if style::line(ui, create, "Criar um grupo", "Escolha um nome e convide.").clicked() {
            self.entry = Some(Entry::Create);
        }
        let join = Lead::Tile(Icon::Ticket, style::LILAC);
        if style::line(ui, join, "Entrar com convite", "Cole o link ou o código.").clicked() {
            self.entry = Some(Entry::Join);
        }
    }

    fn entry_dialog(&mut self, ctx: &egui::Context) {
        let Some(entry) = self.entry else {
            return;
        };
        let has_nick = sincro_protocol::validate_name(&self.onboarding_nick).is_ok();
        let reply = if entry == Entry::Create {
            let ready = has_nick && !self.onboarding_group_name.trim().is_empty();
            Dialog {
                id: "criar",
                title: "Criar um grupo",
                detail: "Dê um nome e chame seus amigos depois.",
                color: style::PEACH,
                faces: &[Face::Cat, Face::Ghost, Face::Bear],
                cancel: "Cancelar",
                action: Some(("Criar grupo e entrar", ready)),
            }
            .show(ctx, |ui| {
                row(ui, "Nome do grupo", "", |ui| {
                    style::first_field(ui, &mut self.onboarding_group_name, "Ex.: Amigos");
                });
                row(ui, "Seu apelido", "", |ui| {
                    ui.add(field(&mut self.onboarding_nick, "Ex.: Gabriel"));
                    ui.label(muted("É assim que seus amigos vão ver você.", 14.));
                });
                row(ui, "Conexão", "", |ui| {
                    network_choice(ui, &mut self.new_internet)
                });
                row(ui, "Salas prontas", "", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for name in ["Geral", "Jogos", "Desenvolvimento"] {
                            Frame::NONE
                                .fill(style::SURFACE)
                                .corner_radius(12)
                                .inner_margin(Margin::symmetric(12, 7))
                                .show(ui, |ui| ui.label(strong(format!("# {name}"), 14.)));
                        }
                    });
                    ui.label(muted("Você pode mudar as salas depois.", 14.));
                });
            })
        } else {
            let text = self.onboarding_invite_text.trim();
            let empty = text.is_empty();
            let invite = InviteToken::decode_string(text).ok();
            Dialog {
                id: "entrar",
                title: "Entrar com convite",
                detail: if self.ctrl.core.manifest.is_some() {
                    "Entrar encerra a sessão atual e guarda seu grupo."
                } else {
                    "Confira o grupo e o dono antes de entrar."
                },
                color: style::LILAC,
                faces: &[Face::Ghost],
                cancel: "Cancelar",
                action: Some(("Entrar no grupo", has_nick && invite.is_some())),
            }
            .show(ctx, |ui| {
                row(ui, "Link ou código", "", |ui| {
                    style::first_field(
                        ui,
                        &mut self.onboarding_invite_text,
                        "Cole aqui com Ctrl + V",
                    );
                    if !empty && invite.is_none() {
                        let text = "Convite inválido ou incompleto. Copie o link inteiro.";
                        ui.label(muted(text, 14.).color(style::DANGER));
                    }
                });
                if let Some(invite) = &invite {
                    row(ui, "Convite de", "", |ui| {
                        info(ui, style::MINT, |ui| {
                            ui.add(Label::new(strong(&invite.group_name, 15.5)).truncate());
                            ui.label(muted("Identificação do dono", 14.));
                            let code = RichText::new(invite.owner_id.fingerprint());
                            ui.label(code.monospace().size(13.).color(style::WARN));
                            let address = match invite.route {
                                InviteRoute::Vpn {addr,..} => format!("Endereço na VPN: {addr}"),
                                InviteRoute::Iroh {..} => "Internet via Iroh. Ao entrar, você usa o serviço de encontro da n0, que também pode retransmitir dados criptografados.".into(),
                            };
                            ui.label(muted(address, 13.));
                        });
                    });
                }
                row(ui, "Seu apelido", "", |ui| {
                    ui.add(field(&mut self.onboarding_nick, "Ex.: Gabriel"));
                });
                row(ui, "Seu ID", "", |ui| {
                    ui.add_space(3.);
                    let code = RichText::new(self.ctrl.core.local_peer_id.fingerprint());
                    ui.label(code.monospace().size(13.).color(style::WARN));
                    ui.label(muted("Quem convidou confere antes de aprovar.", 14.));
                });
            })
        };
        match reply {
            Reply::Stay => {}
            Reply::Close => self.entry = None,
            Reply::Confirm if entry == Entry::Create => {
                let group = self.onboarding_group_name.clone();
                let nick = self.onboarding_nick.clone();
                self.ctrl.internet = self.new_internet;
                self.ctrl.create_group(&group, &nick);
                self.new_internet = false;
                if self.ctrl.core.manifest.is_some() {
                    self.entry = None;
                }
            }
            Reply::Confirm => {
                let invite = self.onboarding_invite_text.trim().to_string();
                let nick = self.onboarding_nick.clone();
                self.ctrl.join_with_invite(&invite, &nick);
                self.entry = None;
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width(236.)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(style::BG).inner_margin(Margin {
                left: 4,
                right: 8,
                top: 8,
                bottom: 12,
            }))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        self.applicants(ui);
                        if button(
                            ui,
                            Look::Fill(style::LILAC),
                            Some(Icon::Users),
                            "Convidar amigos",
                            44.,
                        )
                        .clicked()
                        {
                            self.show_invite_modal = true;
                        }
                        ui.add_space(12.);
                        self.rooms(ui);
                        ui.add_space(18.);
                        self.friends(ui);
                    });
            });
    }

    /// Pedidos para entrar no grupo. Só o dono vê e responde.
    fn applicants(&mut self, ui: &mut egui::Ui) {
        if !self.ctrl.core.is_owner() {
            return;
        }
        let pending: Vec<_> = self
            .ctrl
            .core
            .pending_applicants
            .values()
            .cloned()
            .collect();
        for app in pending {
            Frame::NONE
                .fill(style::PANEL)
                .stroke(Stroke::new(1.5_f32, style::PEACH))
                .corner_radius(18)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        style::face(ui, Face::of(&app.peer_id.0), 38.);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.;
                            ui.add(Label::new(strong(&app.nickname, 15.5)).truncate());
                            ui.label(muted("quer entrar no grupo", 13.5));
                        });
                    });
                    let code = RichText::new(app.peer_id.fingerprint());
                    ui.label(code.monospace().size(11.5).color(style::WARN))
                        .on_hover_text("Confira este código com a pessoa antes de aprovar.");
                    ui.add_space(4.);
                    ui.horizontal(|ui| {
                        if button(ui, Look::Fill(style::MINT), None, "Aprovar", 36.).clicked() {
                            self.ctrl.approve_applicant(app.peer_id);
                        }
                        if button(ui, Look::Ghost, None, "Recusar", 36.).clicked() {
                            self.ctrl.reject_applicant(app.peer_id);
                        }
                    });
                });
            ui.add_space(12.);
        }
    }

    fn section(ui: &mut egui::Ui, name: &str, add: Option<&str>) -> bool {
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.set_height(32.);
            ui.add_space(12.);
            ui.label(strong(name, 14.).color(style::MUTED));
            if let Some(hint) = add {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(4.);
                    clicked = icon_button(ui, Look::Ghost, Icon::Plus, hint, 32.).clicked();
                });
            }
        });
        clicked
    }

    fn rooms(&mut self, ui: &mut egui::Ui) {
        let owner = self.ctrl.core.is_owner();
        if Self::section(ui, "Salas", owner.then_some("Criar sala fixa")) {
            self.new_room_name.clear();
            self.new_room = Some(RoomKind::Fixed);
        }
        let fixed = self
            .ctrl
            .core
            .manifest
            .as_ref()
            .map(|m| m.body.fixed_rooms.clone())
            .unwrap_or_default();
        for room in fixed {
            let active = self.ctrl.core.active_room == Some(room.room_id);
            let count = self.ctrl.room_participant_count(room.room_id);
            let response = style::room(ui, &room.name, Icon::Hash, count, active, owner);
            if response.clicked() && !active {
                self.ctrl.join_room(room.room_id);
            }
            if owner {
                let mut spot = response.rect;
                spot.min.x = spot.right() - 38.;
                let mut menu = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(room.room_id)
                        .max_rect(spot)
                        .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
                );
                let dots = strong("•••", 10.).color(if active { style::INK } else { style::MUTED });
                let dots = egui::Button::new(dots).frame(false);
                egui::menu::menu_custom_button(&mut menu, dots, |ui| {
                    if menu_item(ui, Icon::Edit, "Renomear sala", style::TEXT) {
                        self.rename_room_target = Some((room.room_id, room.name.clone()));
                    }
                    if menu_item(ui, Icon::Trash, "Excluir sala", style::DANGER) {
                        self.ctrl.delete_fixed_room(room.room_id);
                    }
                })
                .response
                .on_hover_text(format!("Opções de {}", room.name));
            }
        }

        ui.add_space(12.);
        if Self::section(ui, "Temporárias", Some("Criar sala temporária")) {
            self.new_room_name.clear();
            self.new_room = Some(RoomKind::Temporary);
        }
        let temporary: Vec<_> = self
            .ctrl
            .core
            .temp_rooms
            .values()
            .map(|t| t.definition.clone())
            .collect();
        if temporary.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(12.);
                ui.label(muted("Nenhuma aberta agora.", 14.));
            });
        }
        for room in temporary {
            let active = self.ctrl.core.active_room == Some(room.room_id);
            let count = self.ctrl.room_participant_count(room.room_id);
            let response = style::room(ui, &room.name, Icon::Clock, count, active, false);
            if response.clicked() && !active {
                self.ctrl.join_room(room.room_id);
            }
        }
    }

    fn friends(&mut self, ui: &mut egui::Ui) {
        Self::section(ui, "Amigos do grupo", None);
        let me = self.ctrl.core.local_peer_id;
        let room = self
            .ctrl
            .core
            .active_room
            .and_then(|id| self.ctrl.core.room(id))
            .cloned();
        let leader = room.as_ref().map(|r| r.leader);
        let status = if leader == Some(me) {
            "você · líder"
        } else {
            "você"
        };
        let live = self.ctrl.core.active_local_stream().is_some();
        let nick = self.ctrl.core.local_nickname.clone();
        style::person(ui, Face::Bear, &nick, status, style::MINT, live);

        let peers: Vec<_> = self.ctrl.core.peers.values().cloned().collect();
        for peer in &peers {
            let here = room
                .as_ref()
                .is_some_and(|r| self.ctrl.core.present(peer.peer_id, r.room_id));
            let can_manage = here && leader == Some(me);
            let status = match peer.status {
                PeerStatus::Online if here && leader == Some(peer.peer_id) => "líder da sala",
                PeerStatus::Online if here => "nesta sala",
                PeerStatus::Online => "online",
                PeerStatus::Suspect => "reconectando",
                _ => "offline",
            };
            let color = if here { style::MINT } else { style::MUTED };
            let face = self.face_of(peer.peer_id);
            let live = peer.publishing.is_some();
            let response = style::person(ui, face, &peer.nickname, status, color, live)
                .on_hover_text("Botão direito para ver opções");
            response.context_menu(|ui| {
                ui.set_width(style::MENU);
                ui.horizontal(|ui| {
                    ui.add_space(4.);
                    style::face(ui, face, 38.);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        ui.add(Label::new(strong(&peer.nickname, 15.5)).truncate());
                        let detail = match peer.rtt_ms {
                            Some(rtt) => format!("{status} · {rtt} ms"),
                            None => status.into(),
                        };
                        ui.label(muted(detail, 13.5));
                    });
                });
                ui.add_space(6.);
                if here && let Some(stream) = &peer.publishing {
                    if menu_item(ui, Icon::Eye, "Assistir à tela", style::TEXT) {
                        self.ctrl.watch_stream(stream.stream_id);
                    }
                    if can_manage
                        && menu_item(ui, Icon::Close, "Interromper transmissão", style::DANGER)
                    {
                        self.ctrl.cut_stream(peer.peer_id);
                    }
                }
                if can_manage && menu_item(ui, Icon::Crown, "Passar liderança", style::TEXT) {
                    self.ctrl.pass_leader(peer.peer_id);
                }
                if menu_item(ui, Icon::Copy, "Copiar apelido", style::TEXT) {
                    ui.ctx().copy_text(peer.nickname.clone());
                }
            });
        }
        if !peers.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(12.);
                let hint = "Clique com o botão direito em um amigo para ver opções.";
                ui.add(Label::new(muted(hint, 13.)).wrap());
            });
        }
    }

    /// Faixa fixa enquanto a sua tela está sendo enviada.
    fn live_banner(&mut self, ui: &mut egui::Ui) {
        let Some(stream) = self.ctrl.core.active_local_stream().cloned() else {
            return;
        };
        let viewers = match self.ctrl.core.local_subscribers.len() {
            0 => "ninguém assistindo ainda".into(),
            1 => "1 pessoa assistindo".into(),
            n => format!("{n} pessoas assistindo"),
        };
        let metrics = self
            .ctrl
            .metrics
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();
        Frame::NONE
            .fill(Color32::from_rgb(48, 29, 34))
            .stroke(Stroke::new(1.5_f32, style::PEACH))
            .corner_radius(20)
            .inner_margin(Margin::symmetric(16, 11))
            .show(ui, |ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 44.),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let wide = ui.available_width() > 520.;
                        let label = if wide { "Parar transmissão" } else { "Parar" };
                        let stop = button(ui, Look::Fill(style::PEACH), None, label, 44.);
                        if stop.clicked() {
                            self.ctrl.stop_local_share();
                        }
                        let mut preview = self.ctrl.local_preview_enabled;
                        let label = if wide { "Ver minha prévia" } else { "Prévia" };
                        if check(ui, &mut preview, label).changed() {
                            self.ctrl.set_local_preview(preview);
                        }
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.spacing_mut().item_spacing.y = 0.;
                            ui.add_space(1.);
                            let title = heading("Você está ao vivo", 18.).color(style::PEACH);
                            ui.add(Label::new(title).truncate());
                            let detail = format!(
                                "{} · {viewers} · {:.0}/{} fps",
                                stream.source_label,
                                metrics.tx_fps,
                                metrics.tx_format.map_or(stream.fps, |(_, fps)| fps)
                            );
                            let hardware = if metrics.encoder_hardware { "HW" } else { "SW" };
                            ui.add(Label::new(muted(detail, 14.)).truncate())
                                .on_hover_text(format!("{} kbps ({hardware})", metrics.tx_kbps));
                        });
                    },
                );
                if self.ctrl.sending_audio() {
                    ui.horizontal(|ui| {
                        let sound = match &self.audio_app {
                            Some(app) if self.sound_mode == SoundMode::Only => {
                                format!("Enviando só o som de {}", app.name)
                            }
                            Some(app) => format!("Enviando o som do PC, menos {}", app.name),
                            None => "Enviando o som do PC inteiro".into(),
                        };
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let off = button(ui, Look::Soft, Some(Icon::Mute), "Desligar som", 38.);
                            if off.clicked() {
                                self.ctrl.stop_audio();
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                let text = muted(sound, 14.).color(style::WARN);
                                ui.add(Label::new(text).truncate());
                            });
                        });
                    });
                }
            });
        ui.add_space(12.);
    }

    fn render_main_stage(&mut self, ctx: &egui::Context) {
        let compact = ctx.screen_rect().width() < 900.;
        let margin = match (self.fullscreen, compact) {
            (true, _) => Margin::same(14),
            (_, true) => Margin {
                left: 12,
                right: 12,
                top: 6,
                bottom: 14,
            },
            _ => Margin {
                left: 16,
                right: 28,
                top: 8,
                bottom: 20,
            },
        };
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(style::BG).inner_margin(margin))
            .show(ctx, |ui| {
                self.config_warning(ui);
                self.live_banner(ui);
                match self.ctrl.core.active_room {
                    Some(_) => self.active_room(ui),
                    None => {
                        let size = ui.available_size() - vec2(0., 74.);
                        self.cinema(ui, size, None);
                        ui.add_space(14.);
                        let title = "Escolha uma sala para começar";
                        Self::footer_text(ui, title, "Entrar na sala não mostra a sua tela.");
                    }
                }
            });
    }

    fn header(&mut self, ctx: &egui::Context, cursor: Option<[f32; 2]>) {
        use sincro_win::window::HEADER;
        egui::TopBottomPanel::top("janela")
            .exact_height(HEADER)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(style::BG))
            .show(ctx, |ui| {
                let row = ui.max_rect();
                let y = row.center().y;
                let at = |x| egui::pos2(x, y);
                ui.put(
                    egui::Rect::from_center_size(at(39.), Vec2::splat(40.)),
                    egui::Image::new((self.logo.id(), Vec2::splat(40.))),
                );
                style::window_buttons(ui, cursor);
                let vpn = egui::Rect::from_center_size(at(row.right() - 218.), vec2(136., 36.));
                ui.allocate_new_ui(
                    egui::UiBuilder::new()
                        .max_rect(vpn)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| self.vpn_status(ui),
                );
                let core = &self.ctrl.core;
                let group = core.manifest.as_ref().map(|g| g.body.group_name.as_str());
                let compact = row.width() < 940.;
                let start = if compact { 230. } else { 330. };
                style::paint_line(
                    ui,
                    group.unwrap_or("Sincro"),
                    style::title(if compact { 22. } else { 26. }),
                    style::TEXT,
                    at(94.),
                    start - 114.,
                );
                if group.is_none() {
                    return;
                }
                let room = core.active_room;
                let name = room
                    .and_then(|id| core.room(id))
                    .map_or("Salas", |r| &r.name);
                let activity = if let Some(stream) = core.active_local_stream() {
                    let label = if compact {
                        "Transmitindo".into()
                    } else {
                        let (height, fps) = self
                            .ctrl
                            .metrics
                            .lock()
                            .ok()
                            .and_then(|m| m.tx_format)
                            .unwrap_or((stream.height, stream.fps));
                        format!("Transmitindo · {height}p {fps} FPS")
                    };
                    Some((label, style::PEACH))
                } else if core.currently_viewing_stream().is_some() {
                    let who = self
                        .ctrl
                        .viewer_publisher
                        .and_then(|id| core.peers.get(&id));
                    Some((
                        who.map_or_else(
                            || "Assistindo".into(),
                            |p| format!("Assistindo {}", p.nickname),
                        ),
                        style::MINT,
                    ))
                } else {
                    None
                };
                let end = vpn.left() - 8.;
                let available = end - start;
                let reserved = if activity.is_some() {
                    (available * 0.62).min(248.)
                } else {
                    0.
                };
                let width = style::paint_line(
                    ui,
                    name,
                    style::title(if compact { 23. } else { 30. }),
                    style::TEXT,
                    at(start),
                    available - reserved - 12.,
                );
                let mut x = start + width + 14.;
                if let Some(id) = room {
                    let count = core.participants_in_room(id).len();
                    let temporary = if core.temp_rooms.contains_key(&id) {
                        " · temporária"
                    } else {
                        ""
                    };
                    if end - x - reserved > 76. {
                        x += style::paint_line(
                            ui,
                            &format!("{count} na sala{temporary}"),
                            style::bold(15.),
                            style::MUTED,
                            at(x),
                            end - x - reserved,
                        ) + 20.;
                    }
                }
                if let Some((text, color)) = activity {
                    ui.painter().circle_filled(at(x + 4.), 4., color);
                    style::paint_line(
                        ui,
                        &text,
                        style::bold(15.),
                        color,
                        at(x + 16.),
                        end - x - 16.,
                    );
                }
            });
    }

    fn footer_text(ui: &mut egui::Ui, title: &str, detail: &str) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            ui.add(Label::new(heading(title, 20.)).truncate());
            ui.add(Label::new(muted(detail, 15.)).truncate());
        });
    }

    fn active_room(&mut self, ui: &mut egui::Ui) {
        let viewing = self.ctrl.core.currently_viewing_stream();
        let show_video = self.video_active();
        let streams: Vec<_> = self
            .ctrl
            .available_streams_in_active_room()
            .into_iter()
            .filter(|(_, _, local)| !local)
            .collect();
        // O palco já oferece a primeira transmissão. A lista aparece quando há o que escolher.
        let choose = !self.fullscreen
            && (streams.len() > 1 || (show_video && viewing.is_none() && !streams.is_empty()));
        let reserve = 66. + if choose { 50. } else { 0. };
        let size = vec2(
            ui.available_width(),
            (ui.available_height() - reserve).max(80.),
        );
        if show_video {
            let overlay = self.video_overlay(viewing.is_some());
            let response = ui
                .allocate_ui(size, |ui| {
                    self.video_view.ui(ui, &self.ctrl.video_slot, &overlay)
                })
                .inner;
            if response.double_clicked() {
                self.toggle_fullscreen(ui.ctx());
            }
        } else {
            let first = streams.first();
            let label = first.map(|(name, _, _)| format!("Assistir à tela de {name}"));
            if self.cinema(ui, size, label.as_deref())
                && let Some((_, stream, _)) = first
            {
                self.ctrl.watch_stream(stream.stream_id);
            }
        }
        ui.add_space(14.);
        if choose {
            ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (name, stream, _) in &streams {
                        let selected = viewing == Some(stream.stream_id);
                        let (look, text) = if selected {
                            (Look::Fill(style::MINT), format!("Assistindo {name}"))
                        } else {
                            (Look::Soft, format!("Assistir {name}"))
                        };
                        let details =
                            format!("{}×{} · {} fps", stream.width, stream.height, stream.fps);
                        if button(ui, look, Some(Icon::Eye), &text, 38.)
                            .on_hover_text(details)
                            .clicked()
                            && !selected
                        {
                            self.ctrl.watch_stream(stream.stream_id);
                        }
                    }
                });
            });
        }
        let watching = streams
            .iter()
            .find(|(_, stream, _)| viewing == Some(stream.stream_id))
            .map(|(name, _, _)| name.clone());
        let live = streams.first().map(|(name, _, _)| name.clone());
        self.stage_footer(ui, watching, live, viewing.is_some(), show_video);
    }

    fn video_overlay(&self, viewing: bool) -> String {
        let m = self
            .ctrl
            .metrics
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if !viewing {
            let hardware = if m.encoder_hardware { "HW" } else { "SW" };
            return format!(
                "Sua prévia · {:.0} fps · {} kbps ({hardware})",
                m.tx_fps, m.tx_kbps
            );
        }
        let rtt = self
            .ctrl
            .viewer_publisher
            .and_then(|pid| self.ctrl.core.peers.get(&pid))
            .and_then(|p| p.rtt_ms)
            .map(|r| format!(" · {r} ms"))
            .unwrap_or_default();
        let route = match self
            .ctrl
            .viewer_publisher
            .and_then(|id| self.ctrl.routes.get(&id))
            .copied()
        {
            Some("Iroh relay") => " · Retransmissor",
            Some("Iroh direto") => " · Direto",
            _ => "",
        };
        format!(
            "{}×{} · {:.0} fps{rtt}{route}",
            m.rx_width, m.rx_height, m.rx_fps
        )
    }

    fn stage_footer(
        &mut self,
        ui: &mut egui::Ui,
        watching: Option<String>,
        live: Option<String>,
        viewing: bool,
        show_video: bool,
    ) {
        let sharing = self.ctrl.core.active_local_stream().is_some();
        let (title, detail) = if let Some(name) = &watching {
            let detail = match self.ctrl.core.view_phase {
                ViewPhase::Subscribing(_) => "Pedindo o vídeo…",
                ViewPhase::Buffering(_) => "Aguardando a primeira imagem…",
                _ => "Você está assistindo.",
            };
            (format!("Tela de {name}"), detail.into())
        } else if let ViewPhase::Ended(msg) | ViewPhase::Failed(msg) = &self.ctrl.core.view_phase {
            ("A sala está aberta".into(), msg.clone())
        } else if sharing {
            let text = if show_video {
                "Esta é a sua prévia."
            } else {
                "Sua prévia está desligada."
            };
            ("Sua tela está ao vivo".into(), text.into())
        } else if let Some(name) = &live {
            (
                format!("{name} está ao vivo"),
                "Assista quando quiser.".into(),
            )
        } else {
            let text = "Ninguém está transmitindo agora.";
            ("A sala está aberta".into(), text.into())
        };
        let size = vec2(ui.available_width(), 50.);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.;
            let wide = ui.available_width() > 560.;
            if self.fullscreen {
                let exit = button(ui, Look::Soft, Some(Icon::Full), "Sair da tela cheia", 48.);
                if exit.on_hover_text("Esc").clicked() {
                    self.toggle_fullscreen(ui.ctx());
                }
            } else {
                if !sharing
                    && style::action(
                        ui,
                        Look::Fill(style::PEACH),
                        Icon::Screen,
                        "Compartilhar tela",
                        !viewing,
                    )
                    .clicked()
                {
                    self.open_share();
                }
                let room = wide && !viewing;
                if style::action(ui, Look::Soft, Icon::Exit, "Sair da sala", room).clicked() {
                    self.ctrl.leave_room();
                }
                if show_video
                    && icon_button(ui, Look::Soft, Icon::Full, "Tela cheia", 48.).clicked()
                {
                    self.toggle_fullscreen(ui.ctx());
                }
            }
            if viewing {
                if style::action(ui, Look::Soft, Icon::Close, "Parar de assistir", wide).clicked() {
                    self.ctrl.stop_viewing();
                    self.video_view.clear();
                }
                // Enquanto você envia som, o das outras telas fica mudo para não dar eco.
                if !self.ctrl.sending_audio() {
                    ui.add_space(6.);
                    ui.spacing_mut().slider_width = if wide { 90. } else { 56. };
                    let slider =
                        egui::Slider::new(&mut self.ctrl.volume, 0..=100).show_value(false);
                    if ui.add(slider).on_hover_text("Volume").changed() {
                        self.ctrl.muted = false;
                    }
                    let (icon, name) = if self.ctrl.muted {
                        (Icon::Mute, "Ligar o som")
                    } else {
                        (Icon::Sound, "Silenciar")
                    };
                    if icon_button(ui, Look::Ghost, icon, name, 40.).clicked() {
                        self.ctrl.muted = !self.ctrl.muted;
                    }
                }
            }
            if ui.available_width() > 90. {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    Self::footer_text(ui, &title, &detail);
                });
            }
        });
    }

    /// Paisagem do palco vazio. Com `watch`, mostra o botão para assistir e diz se foi clicado.
    fn cinema(&mut self, ui: &mut egui::Ui, size: Vec2, watch: Option<&str>) -> bool {
        let texture = self.landscape.get_or_insert_with(|| {
            let bytes = include_bytes!("../assets/cinema.png");
            style::load_png(ui.ctx(), "cinema", bytes)
        });
        let size = size.max(Vec2::splat(1.));
        let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let scale = (size.x / texture.size_vec2().x).max(size.y / texture.size_vec2().y);
        let crop = egui::Rect::from_center_size(
            Vec2::splat(0.5).to_pos2(),
            size / (texture.size_vec2() * scale),
        );
        egui::Image::new((texture.id(), size))
            .uv(crop)
            .corner_radius(26)
            .paint_at(ui, area);
        let Some(label) = watch else {
            return false;
        };
        let spot = egui::Rect::from_center_size(area.center(), vec2(area.width() - 24., 56.));
        let place = egui::UiBuilder::new()
            .max_rect(spot)
            .layout(Layout::top_down(Align::Center));
        // Filho solto: o botão fica por cima sem mexer no que vem depois do palco.
        let mut over = ui.new_child(place);
        button(
            &mut over,
            Look::Fill(style::PEACH),
            Some(Icon::Eye),
            label,
            54.,
        )
        .clicked()
    }

    fn open_share(&mut self) {
        self.ctrl.refresh_capture_sources();
        self.selected_source_idx = 0;
        self.share_preset = self.ctrl.settings.default_preset;
        self.sound_mode = SoundMode::Off;
        self.source_kind = SourceKind::Monitor;
        self.audio_app = None;
        self.search_app.clear();
        self.show_share_modal = true;
    }

    fn share_dialog(&mut self, ctx: &egui::Context) {
        if self.ctrl.core.active_room.is_none() {
            self.show_share_modal = false;
            return;
        }
        use sincro_win::audio::Source;
        let source = self
            .ctrl
            .share_sources
            .get(self.selected_source_idx)
            .filter(|s| s.kind == self.source_kind)
            .cloned();
        let sound = match self.sound_mode {
            SoundMode::Off => None,
            SoundMode::Computer => Some(Source::Computer),
            SoundMode::Except => self.audio_app.clone().map(Source::Except),
            SoundMode::Only => self.audio_app.clone().map(Source::Only),
        };
        let ready = source.is_some() && (self.sound_mode == SoundMode::Off || sound.is_some());
        let reply = Dialog {
            id: "compartilhar",
            title: "Compartilhar tela",
            detail: "Só quem está na sala consegue assistir.",
            color: style::PEACH,
            faces: &[Face::Cat],
            cancel: "Cancelar",
            action: Some(("Iniciar transmissão", ready)),
        }
        .show(ctx, |ui| {
            row(ui, "O que mostrar", "", |ui| self.share_source(ui));
            row(ui, "Qualidade", "", |ui| {
                quality(ui, &mut self.share_preset);
            });
            row(ui, "Som", "Sem microfone", |ui| self.sound_options(ui));
        });
        match reply {
            Reply::Stay => return,
            Reply::Close => {}
            Reply::Confirm => {
                if let Some(source) = source {
                    self.ctrl
                        .start_local_share(source, self.share_preset, sound);
                }
            }
        }
        self.show_share_modal = false;
    }

    fn share_source(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let kinds = [SourceKind::Monitor, SourceKind::Window];
            let active = usize::from(self.source_kind == SourceKind::Window);
            if let Some(i) = tabs(ui, 190., &[(None, "Telas"), (None, "Janelas")], active)
                && i != active
            {
                self.source_kind = kinds[i];
                self.selected_source_idx = usize::MAX;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, Look::Ghost, Some(Icon::Refresh), "Atualizar", 38.).clicked() {
                    let previous = self
                        .ctrl
                        .share_sources
                        .get(self.selected_source_idx)
                        .cloned();
                    self.ctrl.refresh_capture_sources();
                    self.selected_source_idx = self
                        .ctrl
                        .share_sources
                        .iter()
                        .position(|s| {
                            previous.as_ref().is_some_and(|old| {
                                s.handle == old.handle && s.kind == old.kind && s.name == old.name
                            })
                        })
                        .unwrap_or(usize::MAX);
                }
            });
        });
        let screens = self.source_kind == SourceKind::Monitor;
        let sources: Vec<_> = self
            .ctrl
            .share_sources
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind == self.source_kind)
            .collect();
        if sources.is_empty() {
            ui.label(muted("Nada para mostrar aqui. Tente atualizar.", 14.5));
        } else {
            let cols = sources.len().min(if screens { 3 } else { 2 }) as f32;
            let width = (ui.available_width() - (cols - 1.) * ui.spacing().item_spacing.x) / cols;
            ScrollArea::horizontal()
                .id_salt(("sources", screens))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (n, (idx, src)) in sources.into_iter().enumerate() {
                            let (icon, title) = if screens {
                                let main = if src.is_primary { " · Principal" } else { "" };
                                (Icon::Screen, format!("Tela {}{main}", n + 1))
                            } else {
                                (Icon::Window, src.name.clone())
                            };
                            let detail = if screens {
                                format!("{} × {}", src.width, src.height)
                            } else {
                                String::new()
                            };
                            let selected = self.selected_source_idx == idx;
                            let size = vec2(width, if screens { 78. } else { 62. });
                            if option(ui, size, Some(icon), &title, &detail, selected)
                                .on_hover_text(&src.name)
                                .clicked()
                            {
                                self.selected_source_idx = idx;
                            }
                        }
                    });
                    ui.add_space(4.);
                });
        }
        ui.horizontal(|ui| {
            check(ui, &mut self.ctrl.settings.capture_cursor, "Mostrar cursor");
            ui.add_space(14.);
            let mut preview = self.ctrl.local_preview_enabled;
            if check(ui, &mut preview, "Ver minha prévia")
                .on_hover_text("Usa mais placa de vídeo")
                .changed()
            {
                self.ctrl.set_local_preview(preview);
            }
        });
    }

    fn sound_options(&mut self, ui: &mut egui::Ui) {
        let options = [
            (SoundMode::Off, Icon::Mute, "Sem som"),
            (SoundMode::Computer, Icon::Sound, "PC inteiro"),
            (SoundMode::Except, Icon::Minus, "Tudo menos"),
            (SoundMode::Only, Icon::App, "Só um app"),
        ];
        ui.columns(4, |cols| {
            for (col, (mode, icon, label)) in cols.iter_mut().zip(options) {
                let size = vec2(col.available_width(), 62.);
                if option(col, size, Some(icon), label, "", self.sound_mode == mode).clicked()
                    && self.sound_mode != mode
                {
                    self.sound_mode = mode;
                    self.search_app.clear();
                    self.audio_app = None;
                    if matches!(mode, SoundMode::Only | SoundMode::Except) {
                        self.applications = sincro_win::audio::applications();
                        if mode == SoundMode::Except {
                            self.audio_app = self
                                .applications
                                .iter()
                                .find(|a| a.name == "discord.exe")
                                .cloned();
                        }
                    }
                }
            }
        });
        if matches!(self.sound_mode, SoundMode::Only | SoundMode::Except) {
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 44.;
                ui.visuals_mut().widgets.inactive.weak_bg_fill = style::BG;
                let label = self
                    .audio_app
                    .as_ref()
                    .map(|a| a.name.trim_end_matches(".exe"))
                    .unwrap_or("Escolha um aplicativo");
                egui::ComboBox::from_id_salt("audio_app")
                    .width(ui.available_width() - 52.)
                    .height(180.)
                    .truncate()
                    .selected_text(strong(label, 15.5))
                    .show_ui(ui, |ui| {
                        ui.add(field(&mut self.search_app, "Buscar aplicativo"));
                        let search = self.search_app.trim().to_lowercase();
                        for app in self
                            .applications
                            .iter()
                            .filter(|a| a.name.contains(&search))
                        {
                            ui.selectable_value(
                                &mut self.audio_app,
                                Some(app.clone()),
                                format!("{} · {}", app.name, app.pid),
                            );
                        }
                    })
                    .response
                    .on_hover_text(
                        "O filtro vale para o aplicativo inteiro, incluindo todas as abas.",
                    );
                let refresh = "Atualizar aplicativos";
                if icon_button(ui, Look::Ghost, Icon::Refresh, refresh, 42.).clicked() {
                    self.applications = sincro_win::audio::applications();
                    self.audio_app.take_if(|a| !self.applications.contains(a));
                }
            });
        } else if self.sound_mode == SoundMode::Computer {
            let text = "Inclui chamadas e notificações.";
            ui.label(muted(text, 14.).color(style::WARN));
        }
    }

    fn invite_dialog(&mut self, ctx: &egui::Context) {
        let invite = self.ctrl.invite();
        let reply = Dialog {
            id: "membros",
            title: "Convite e membros",
            detail: "Compartilhe o convite em uma conversa privada.",
            color: style::LILAC,
            faces: &[Face::Ghost],
            cancel: "Fechar",
            action: None,
        }
        .show(ctx, |ui| {
            match invite {
                Ok(token) => {
                    info(ui, style::LILAC, |ui| {
                        ui.label(strong(&token.group_name, 19.));
                        ui.label(muted(
                            if self.ctrl.internet { "Internet via Iroh · requer Sincro 0.4.0 ou posterior. O dono precisa estar neste grupo." } else { "Convite VPN · o dono precisa estar neste grupo para aprovar novos pedidos." },
                            14.,
                        ));
                        ui.add_space(8.);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.;
                            let link = button(
                                ui,
                                Look::Fill(style::LILAC),
                                Some(Icon::Copy),
                                "Copiar link",
                                44.,
                            )
                            .clicked();
                            let code =
                                button(ui, Look::Soft, Some(Icon::Ticket), "Copiar código", 44.)
                                    .clicked();
                            if link || code {
                                let value = token.encode_string().map(|code| if link {
                                    format!("{}{code}",InviteToken::WEB_LINK)
                                } else { code });
                                match value {
                                    Ok(value) => {
                                        ctx.copy_text(value);
                                        self.ctrl.push_toast(
                                            if link {
                                                "Link copiado."
                                            } else {
                                                "Código copiado."
                                            },
                                            false,
                                        );
                                    }
                                    Err(err) => self.ctrl.push_toast(err.to_string(), true),
                                }
                            }
                        });
                        ui.add_space(6.);
                        ui.label(muted(
                            "O link abre uma página com as opções Abrir no Sincro e Copiar código.",
                            14.,
                        ));
                    });
                }
                Err(e) => {
                    ui.label(muted(e, 14.5).color(style::WARN));
                }
            }
            ui.add_space(14.);
            if !self.ctrl.core.pending_applicants.is_empty() {
                row(ui, "Pedidos", "", |ui| self.applicants(ui));
            }
            let (owner, members) = self
                .ctrl
                .core
                .manifest
                .as_ref()
                .map(|m| (m.body.owner_id, m.body.members.clone()))
                .unwrap_or((self.ctrl.core.local_peer_id, Vec::new()));
            row(ui, "Membros", "", |ui| {
                for member in members {
                    self.member(ui, &member, owner);
                }
            });
        });
        if reply != Reply::Stay {
            self.show_invite_modal = false;
        }
    }

    fn member(
        &mut self,
        ui: &mut egui::Ui,
        member: &sincro_protocol::ApprovedMember,
        owner: PeerId,
    ) {
        let size = vec2(ui.available_width(), 50.);
        ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
            if self.ctrl.core.is_owner()
                && member.peer_id != self.ctrl.core.local_peer_id
                && button(ui, Look::Danger, None, "Revogar", 34.).clicked()
            {
                self.ctrl.revoke_member(member.peer_id);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                style::face(ui, self.face_of(member.peer_id), 42.);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.add_space(5.);
                    ui.horizontal(|ui| {
                        if member.peer_id == owner {
                            ui.label(strong("Dono", 13.).color(style::PEACH));
                        }
                        ui.add(Label::new(strong(&member.nickname, 15.5)).truncate());
                    });
                    let code = RichText::new(member.peer_id.fingerprint());
                    let code = code.monospace().size(11.5).color(style::MUTED);
                    ui.add(Label::new(code).truncate());
                });
            });
        });
    }

    fn settings_dialog(&mut self, ctx: &egui::Context) {
        let pages = [Tab::Profile, Tab::Network, Tab::Diagnostics];
        let names = [
            (Some(Icon::Users), "Perfil"),
            (Some(Icon::Screen), "Rede"),
            (Some(Icon::Gear), "Diagnóstico"),
        ];
        let ready = !self.ctrl.settings.nickname.trim().is_empty();
        let reply = Dialog {
            id: "configuracoes",
            title: "Configurações",
            detail: "Seu perfil, a rede e o diagnóstico.",
            color: style::MINT,
            faces: &[Face::Bear],
            cancel: "Cancelar",
            action: Some(("Salvar", ready)),
        }
        .show(ctx, |ui| {
            let active = pages
                .iter()
                .position(|p| *p == self.settings_tab)
                .unwrap_or(0);
            if let Some(i) = tabs(ui, ui.available_width(), &names, active) {
                self.settings_tab = pages[i];
            }
            ui.add_space(18.);
            // Mesma altura nas três abas, para a janela não pular.
            ui.set_min_height(300.);
            match self.settings_tab {
                Tab::Profile => self.profile_settings(ui),
                Tab::Network => self.network_settings(ui),
                Tab::Diagnostics => self.diagnostics(ui),
            }
        });
        match reply {
            Reply::Stay => {}
            Reply::Close => {
                if let Some(mut before) = self.settings_before.take() {
                    // A escolha de adaptador é aplicada e salva na hora do clique.
                    let now = &self.ctrl.settings;
                    before.internet_groups = now.internet_groups.clone();
                    before.selected_adapter_name = now.selected_adapter_name.clone();
                    before.selected_adapter_ip = now.selected_adapter_ip.clone();
                    self.radmin_path_input = before.radmin_custom_path.clone().unwrap_or_default();
                    self.ctrl.settings = before;
                }
            }
            Reply::Confirm => {
                let path = self.radmin_path_input.trim();
                self.ctrl.settings.radmin_custom_path =
                    (!path.is_empty()).then(|| path.to_string());
                self.ctrl.save_settings();
                self.ctrl.switch_network(self.edit_internet);
                self.onboarding_nick = self.ctrl.core.local_nickname.clone();
                self.ctrl.refresh_vpn();
                self.settings_before = None;
            }
        }
    }

    fn profile_settings(&mut self, ui: &mut egui::Ui) {
        row(ui, "Apelido", "", |ui| {
            ui.add(field(&mut self.ctrl.settings.nickname, "Ex.: Gabriel"));
        });
        #[cfg(windows)]
        row(ui, "Convites", "", |ui| {
            if button(
                ui,
                Look::Soft,
                Some(Icon::Ticket),
                "Ativar links no Windows",
                40.,
            )
            .clicked()
            {
                match crate::links::register() {
                    Ok(()) => self
                        .ctrl
                        .push_toast("Links do Sincro ativados nesta conta do Windows.", false),
                    Err(e) => self
                        .ctrl
                        .push_toast(format!("Não foi possível ativar links. {e}"), true),
                }
            }
            ui.label(muted(
                "Associa sincro:// a este aplicativo agora. Você decide se entra em cada grupo.",
                14.,
            ));
        });
        row(ui, "Qualidade padrão", "", |ui| {
            quality(ui, &mut self.ctrl.settings.default_preset);
        });
        row(ui, "Seu código", "", |ui| {
            ui.add_space(3.);
            let code = RichText::new(self.ctrl.core.local_peer_id.fingerprint());
            ui.label(code.monospace().size(13.).color(style::WARN));
            ui.label(muted("Seus amigos conferem este código com você.", 14.));
        });
        row(ui, "Versão", "", |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("Sincro {}", crate::update::CURRENT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = "Verificar atualizações";
                    if button(ui, Look::Soft, Some(Icon::Refresh), label, 40.).clicked() {
                        self.updater.check();
                    }
                });
            });
            if !self.updater.message.is_empty() {
                ui.label(muted(&self.updater.message, 14.));
            }
        });
        ui.collapsing("Licenças de terceiros", |ui| {
            for (name, license) in [
                ("Baloo 2", include_str!("../assets/fontes/OFL-Baloo2.txt")),
                ("Opus", include_str!("../../../packaging/Opus-LICENSE.txt")),
                ("Nunito", include_str!("../assets/fontes/OFL-Nunito.txt")),
            ] {
                ui.collapsing(name, |ui| {
                    ui.add(
                        egui::Label::new(muted(license, 14.))
                            .wrap()
                            .selectable(true),
                    );
                });
            }
        });
    }

    fn network_settings(&mut self, ui: &mut egui::Ui) {
        if self.ctrl.core.manifest.is_some() {
            row(ui, "Este grupo", "", |ui| {
                network_choice(ui, &mut self.edit_internet);
                if self.edit_internet != self.ctrl.internet {
                    ui.label(muted("Salvar interrompe a transmissão. Os amigos precisam escolher o mesmo modo ou usar um novo convite.",14.).color(style::WARN));
                }
            });
            if self.edit_internet {
                return;
            }
        } else {
            ui.label(muted(
                "Escolha o modo ao criar um grupo ou ao confirmar um convite.",
                14.,
            ));
        }
        if self.ctrl.pending_invite_sent.is_some() && self.ctrl.internet {
            ui.label(muted(self.ctrl.network_status(), 14.));
            return;
        }
        row(ui, "Radmin VPN", "", |ui| {
            let color = if self.vpn_ready() {
                style::MINT
            } else {
                style::WARN
            };
            ui.add_space(8.);
            ui.label(strong(self.ctrl.vpn_state.label_pt(), 15.).color(color));
            ui.horizontal_wrapped(|ui| {
                if self.ctrl.radmin_info.installed {
                    if button(ui, Look::Soft, None, "Abrir Radmin VPN", 40.).clicked() {
                        let _ = self.ctrl.launch_radmin();
                    }
                } else {
                    ui.hyperlink_to(
                        strong("Baixar no site oficial", 15.).color(style::PEACH),
                        "https://www.radmin-vpn.com/br/",
                    );
                }
                let label = "Verificar de novo";
                if button(ui, Look::Ghost, Some(Icon::Refresh), label, 40.).clicked() {
                    self.ctrl.refresh_vpn();
                }
            });
            check(
                ui,
                &mut self.ctrl.settings.launch_radmin_on_start,
                "Abrir o Radmin junto com o Sincro",
            );
            check(
                ui,
                &mut self.ctrl.settings.enable_udp_discovery,
                "Procurar amigos na VPN automaticamente",
            );
        });
        row(ui, "Conexão usada", "", |ui| {
            let adapters: Vec<_> = self
                .ctrl
                .adapters
                .iter()
                .filter(|a| a.is_up && a.looks_like_vpn)
                .cloned()
                .collect();
            if adapters.is_empty() {
                ui.add_space(8.);
                ui.label(muted("Nenhuma VPN ligada foi encontrada.", 14.5));
            }
            for adapter in adapters {
                let selected = self
                    .ctrl
                    .active_adapter
                    .as_ref()
                    .is_some_and(|a| a.ipv4 == adapter.ipv4);
                let size = vec2(ui.available_width(), 54.);
                let ip = adapter.ipv4.to_string();
                if option(ui, size, None, &adapter.friendly_name, &ip, selected).clicked() {
                    self.ctrl.select_adapter_manually(adapter);
                }
            }
        });
        row(ui, "Conectar por IP", "Se um amigo não aparecer", |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(ui, Look::Soft, None, "Conectar", 44.).clicked() {
                        let ip = self.manual_ip_input.clone();
                        self.ctrl.connect_manual_ip(&ip);
                    }
                    ui.add(field(&mut self.manual_ip_input, "26.x.x.x"));
                });
            });
        });
        row(ui, "Local do Radmin", "", |ui| {
            let hint = "Preencha só se não for encontrado";
            ui.add(field(&mut self.radmin_path_input, hint));
        });
        row(ui, "Portas", "", |ui| {
            ui.add_space(9.);
            let settings = &self.ctrl.settings;
            ui.label(muted(
                format!(
                    "UDP {} (descoberta) · UDP {} (QUIC) · TCP {} (reserva)",
                    settings.discovery_port, settings.quic_port, settings.tcp_fallback_port
                ),
                14.,
            ));
        });
    }

    fn diagnostics(&mut self, ui: &mut egui::Ui) {
        row(ui, "Saúde da conexão", "", |ui| {
            ui.label(strong(self.ctrl.network_status(), 15.));
            if !self.ctrl.internet {
                ui.label(muted(self.ctrl.vpn_state.label_pt(), 14.));
            }
            for (id, route) in &self.ctrl.routes {
                if let Some(peer) = self.ctrl.core.peers.get(id) {
                    let status = if peer.status == PeerStatus::Online {
                        "online"
                    } else {
                        "aguardando presença"
                    };
                    let rtt = peer
                        .rtt_ms
                        .map_or(String::new(), |ms| format!(" · {ms} ms"));
                    ui.label(muted(
                        format!("{} · {status} · {route}{rtt}", peer.nickname),
                        14.,
                    ));
                }
            }
            ui.label(muted(self.ctrl.diagnostics.summary(), 14.));
            if !self.ctrl.internet && self.ctrl.active_adapter.is_some() {
                if self.ctrl.firewall_check.is_some() {
                    ui.label(muted("Consultando as regras do Windows…", 14.));
                } else if button(ui, Look::Soft, None, "Verificar firewall", 36.).clicked() {
                    self.ctrl.check_firewall();
                    self.report = None;
                }
                if let Some(result) = &self.ctrl.diagnostics.firewall {
                    ui.label(muted(result, 14.));
                }
            }
        });
        row(ui, "Relatório local", "Últimos 15 minutos", |ui| {
            ui.label(muted(
                "Sem nomes, IPs, chaves ou conteúdo da tela. Você escolhe com quem compartilhar.",
                14.,
            ));
            if button(ui, Look::Soft, None, "Ver relatório", 36.).clicked() {
                self.report = self.ctrl.diagnostics.preview();
                if self.report.is_none() {
                    self.ctrl.push_toast("Nenhuma tentativa recente.", false);
                }
            }
            if let Some(report) = &self.report {
                ScrollArea::vertical()
                    .id_salt("report")
                    .max_height(130.)
                    .show(ui, |ui| {
                        ui.monospace(report.as_str());
                    });
                ui.horizontal_wrapped(|ui| {
                    if button(ui, Look::Soft, Some(Icon::Copy), "Copiar", 36.).clicked() {
                        ui.ctx().copy_text(report.as_str().to_owned());
                        self.ctrl.push_toast("Relatório copiado.", false);
                    }
                    if button(ui, Look::Soft, None, "Salvar na pasta de registros", 36.).clicked() {
                        match self.ctrl.diagnostics.export(report, &self.ctrl.logs_dir()) {
                            Ok(_) => self.ctrl.push_toast(
                                "Relatório salvo. Use Abrir pasta em Registros.",
                                false,
                            ),
                            Err(e) => self
                                .ctrl
                                .push_toast(format!("Não foi possível salvar. {e}"), true),
                        }
                    }
                });
            }
        });

        let devices = |list: &[sincro_win::MftDescriptor]| {
            list.iter()
                .map(|d| format!("{} ({})", d.name, if d.is_hardware { "HW" } else { "SW" }))
                .collect::<Vec<_>>()
        };
        for (label, note, names) in [
            (
                "Envio de vídeo",
                "Encoders H.264",
                devices(&self.ctrl.available_encoders),
            ),
            (
                "Recepção de vídeo",
                "Decoders H.264",
                devices(&self.ctrl.available_decoders),
            ),
        ] {
            row(ui, label, note, |ui| {
                ui.add_space(9.);
                if names.is_empty() {
                    ui.label(muted("Nenhum encontrado.", 14.5).color(style::WARN));
                }
                for name in names {
                    ui.label(muted(name, 14.5));
                }
            });
        }
        row(ui, "Registros", "Ficam só neste PC", |ui| {
            ui.add_space(9.);
            let path = self.ctrl.logs_dir();
            ui.label(muted(path.display().to_string(), 14.));
            if button(ui, Look::Soft, None, "Abrir pasta", 40.).clicked() {
                let _ = std::process::Command::new("explorer").arg(path).spawn();
            }
        });
    }

    fn new_room_dialog(&mut self, ctx: &egui::Context, mut kind: RoomKind) {
        let owner = self.ctrl.core.is_owner();
        let reply = Dialog {
            id: "nova_sala",
            title: "Nova sala",
            detail: if owner {
                "Escolha o tipo e dê um nome."
            } else {
                "Uma sala rápida, que some ao esvaziar."
            },
            color: style::MINT,
            faces: &[Face::Ghost],
            cancel: "Cancelar",
            action: Some(("Criar sala", !self.new_room_name.trim().is_empty())),
        }
        .show(ctx, |ui| {
            if owner {
                row(ui, "Tipo", "", |ui| {
                    ui.columns(2, |cols| {
                        for (col, (value, icon, name, detail)) in cols.iter_mut().zip([
                            (RoomKind::Fixed, Icon::Hash, "Fixa", "fica no grupo"),
                            (
                                RoomKind::Temporary,
                                Icon::Clock,
                                "Temporária",
                                "some ao esvaziar",
                            ),
                        ]) {
                            let size = vec2(col.available_width(), 78.);
                            if option(col, size, Some(icon), name, detail, kind == value).clicked()
                            {
                                kind = value;
                            }
                        }
                    });
                });
            }
            row(ui, "Nome da sala", "", |ui| {
                style::first_field(ui, &mut self.new_room_name, "Ex.: Filme de sexta");
                ui.label(muted(
                    if kind == RoomKind::Temporary {
                        "A sala encerra quando ficar vazia ou quando você sair."
                    } else {
                        "Todo mundo do grupo vai ver esta sala."
                    },
                    14.,
                ));
            });
        });
        self.new_room = Some(kind);
        match reply {
            Reply::Stay => return,
            Reply::Close => {}
            Reply::Confirm => {
                let name = self.new_room_name.clone();
                if kind == RoomKind::Fixed {
                    self.ctrl.create_fixed_room(&name);
                } else {
                    self.ctrl.create_temp_room(&name);
                }
            }
        }
        self.new_room = None;
    }

    fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((room_id, name)) = &mut self.rename_room_target else {
            return;
        };
        let reply = Dialog {
            id: "renomear",
            title: "Renomear sala",
            detail: "O nome muda para todo o grupo.",
            color: style::MINT,
            faces: &[Face::Ghost],
            cancel: "Cancelar",
            action: Some(("Salvar nome", !name.trim().is_empty())),
        }
        .show(ctx, |ui| {
            row(ui, "Nome da sala", "", |ui| {
                style::first_field(ui, name, "Ex.: Jogos");
            });
        });
        if reply == Reply::Confirm {
            self.ctrl.rename_fixed_room(*room_id, name);
        }
        if reply != Reply::Stay {
            self.rename_room_target = None;
        }
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        if self.show_share_modal {
            self.share_dialog(ctx);
        }
        if self.show_invite_modal {
            self.invite_dialog(ctx);
        }
        if let Some(kind) = self.new_room {
            self.new_room_dialog(ctx, kind);
        }
        self.rename_dialog(ctx);
        if self.settings_before.is_some() {
            self.settings_dialog(ctx);
        }
    }

    fn render_toasts(&self, ctx: &egui::Context) {
        if self.ctrl.toasts.is_empty() {
            return;
        }
        // Acima das janelinhas, para um erro ao criar ou copiar não ficar escondido.
        egui::Area::new(egui::Id::new("sincro_toasts"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .anchor(egui::Align2::CENTER_TOP, vec2(0., 16.))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.;
                for toast in &self.ctrl.toasts {
                    let (icon, color) = if toast.is_error {
                        (Icon::Close, style::DANGER)
                    } else {
                        (Icon::Check, style::MINT)
                    };
                    Frame::NONE
                        .fill(style::PANEL)
                        .stroke(Stroke::new(1.5_f32, color))
                        .corner_radius(16)
                        .inner_margin(Margin::symmetric(14, 11))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.set_max_width(360.);
                                let (spot, _) =
                                    ui.allocate_exact_size(Vec2::splat(20.), egui::Sense::hover());
                                style::paint_icon(ui, icon, spot.center(), 17., color);
                                ui.add(Label::new(strong(&toast.text, 14.5)).wrap());
                            });
                        });
                }
            });
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }
}

fn quality(ui: &mut egui::Ui, value: &mut VideoPreset) {
    ui.columns(PRESETS.len(), |cols| {
        for (col, preset) in cols.iter_mut().zip(PRESETS) {
            let size = vec2(col.available_width(), 56.);
            let lines = format!("{}p", preset.max_dimensions().1);
            let rate = format!("{} fps", preset.target_fps());
            if option(col, size, None, &lines, &rate, *value == preset)
                .on_hover_text(preset.label())
                .clicked()
            {
                *value = preset;
            }
        }
    });
}

fn network_choice(ui: &mut egui::Ui, internet: &mut bool) {
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(internet, false, "Radmin VPN");
        ui.radio_value(internet, true, "Internet (Iroh)");
    });
    ui.label(muted(if *internet {
        "Usa a rede pública da n0 para o encontro. O vídeo segue direto quando possível ou passa criptografado pelo retransmissor."
    } else {
        "Todos precisam estar na mesma rede VPN."
    },14.));
}

impl eframe::App for SincroApp {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let in_group = self.ctrl.core.manifest.is_some();
        self.ctrl.poll();
        if in_group && self.ctrl.core.manifest.is_none() {
            self.reset_group_ui();
        }
        if self
            .last_link_check
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
            && self.entry.is_none()
            && self.delete_group.is_none()
            && self.settings_before.is_none()
            && !self.show_share_modal
            && !self.show_invite_modal
            && self.new_room.is_none()
            && self.rename_room_target.is_none()
            && self.ctrl.pending_invite_sent.is_none()
            && !self.video_active()
            && self.ctrl.core.active_local_stream().is_none()
        {
            self.last_link_check = Some(std::time::Instant::now());
            if let Some(link) = self.ctrl.take_invite_link() {
                self.onboarding_invite_text = link;
                self.onboarding_nick = self.ctrl.settings.nickname.clone();
                self.entry = Some(Entry::Join);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        let video_active = self.video_active();
        if !video_active {
            self.video_view.clear();
        }

        if self.fullscreen && (!video_active || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.toggle_fullscreen(ctx);
        }

        let cursor = sincro_win::window::frame(
            frame,
            if self.fullscreen
                || ctx.memory(|m| m.top_modal_layer().is_some() || m.any_popup_open())
            {
                0.
            } else {
                ctx.pixels_per_point()
            },
        );
        if !self.fullscreen {
            self.header(ctx, cursor);
            self.render_rail(ctx);
        }

        if self.ctrl.core.phase == AppPhase::SetupRequired || self.ctrl.core.manifest.is_none() {
            self.render_onboarding(ctx);
        } else {
            if !self.fullscreen {
                self.render_sidebar(ctx);
            }
            self.render_main_stage(ctx);
        }

        self.entry_dialog(ctx);
        self.render_modals(ctx);
        self.render_toasts(ctx);
        self.updater.show(
            ctx,
            self.ctrl.core.active_local_stream().is_some()
                || self.ctrl.core.currently_viewing_stream().is_some(),
        );

        // Video frames request an immediate redraw. Keep polling for network and audio events.

        ctx.request_repaint_after(if video_active {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(250)
        });
    }

    fn on_exit(&mut self) {
        self.ctrl.shutdown();
        self.updater.restart_if_needed();
    }
}
