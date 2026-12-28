use crate::runtime::AppController;
use crate::video_view::VideoView;
use egui::{
    Color32, CornerRadius, FontId, Frame, Margin, RichText, ScrollArea, Stroke, TextEdit, Vec2,
    ViewportCommand,
};
use sincro_core::{AppPhase, PeerStatus, ViewPhase};
use sincro_protocol::{InviteToken, RoomId, VideoPreset};
use sincro_win::{SourceKind, VpnState};
use std::time::Duration;

const BG_CANVAS: Color32 = Color32::from_rgb(16, 14, 24);
const BG_SIDEBAR: Color32 = Color32::from_rgb(24, 20, 33);
const BG_SURFACE: Color32 = Color32::from_rgb(45, 38, 60);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(65, 55, 80);
const PEACH: Color32 = Color32::from_rgb(255, 163, 131);
const ACCENT_WINE: Color32 = Color32::from_rgb(159, 28, 68);
const STATUS_OK: Color32 = Color32::from_rgb(103, 226, 178);
const STATUS_WARN: Color32 = Color32::from_rgb(232, 179, 68);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(242, 244, 248);
const TEXT_MUTED: Color32 = Color32::from_rgb(194, 186, 209);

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

fn option_button(text: &str, selected: bool) -> egui::Button<'static> {
    egui::Button::new(heading(text, 16.).color(if selected { PEACH } else { TEXT_PRIMARY }))
        .corner_radius(12)
        .fill(if selected {
            Color32::from_rgb(66, 42, 49)
        } else {
            BG_SURFACE
        })
        .stroke(Stroke::new(
            1_f32,
            if selected { PEACH } else { BORDER_SUBTLE },
        ))
}

fn artwork(ctx: &egui::Context, name: &str, bytes: &[u8]) -> egui::TextureHandle {
    let icon = eframe::icon_data::from_png_bytes(bytes).expect("PNG incorporado ao Sincro");
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
}

pub struct SincroApp {
    logo: egui::TextureHandle,
    profile: egui::TextureHandle,
    group: egui::TextureHandle,
    ticket: egui::TextureHandle,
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

    show_settings: bool,
    show_invite_modal: bool,
    show_share_modal: bool,
    show_create_temp_modal: bool,
    show_create_fixed_modal: bool,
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
}

impl SincroApp {
    fn video_active(&self) -> bool {
        self.ctrl.core.currently_viewing_stream().is_some()
            || (self.ctrl.local_preview_enabled && self.ctrl.core.active_local_stream().is_some())
    }

    pub fn new(cc: &eframe::CreationContext<'_>, ctrl: AppController) -> Self {
        apply_theme(&cc.egui_ctx);
        let onboarding_nick = ctrl.settings.nickname.clone();
        let share_preset = ctrl.settings.default_preset;
        let radmin_path_input = ctrl.settings.radmin_custom_path.clone().unwrap_or_default();
        Self {
            ctrl,
            updater: crate::update::Updater::new(),
            video_view: VideoView::default(),
            fullscreen: false,
            onboarding_nick,
            onboarding_group_name: "Amigos".into(),
            onboarding_invite_text: String::new(),
            entry: None,
            logo: artwork(
                &cc.egui_ctx,
                "logo",
                include_bytes!("../assets/eclipse.png"),
            ),
            profile: artwork(
                &cc.egui_ctx,
                "perfil",
                include_bytes!("../assets/perfil.png"),
            ),
            group: artwork(&cc.egui_ctx, "grupo", include_bytes!("../assets/grupo.png")),
            ticket: artwork(
                &cc.egui_ctx,
                "convite",
                include_bytes!("../assets/convite.png"),
            ),
            landscape: None,
            show_settings: false,
            show_invite_modal: false,
            show_share_modal: false,
            show_create_temp_modal: false,
            show_create_fixed_modal: false,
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
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .frame(
                Frame::NONE
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(26, 14)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), Vec2::splat(39.)));
                    ui.label(
                        RichText::new("Sincro")
                            .family(egui::FontFamily::Name("heading".into()))
                            .size(27.)
                            .strong(),
                    );
                    if self.ctrl.core.manifest.is_some()
                        && ui
                            .button("‹  Início")
                            .on_hover_text("Encerra a transmissão e volta aos seus grupos")
                            .clicked()
                    {
                        self.ctrl.home();
                        self.video_view.clear();
                        self.show_invite_modal = false;
                        self.show_share_modal = false;
                        self.show_create_temp_modal = false;
                        self.show_create_fixed_modal = false;
                        self.rename_room_target = None;
                        self.onboarding_invite_text.clear();
                        self.onboarding_nick = self.ctrl.settings.nickname.clone();
                    }
                    let ready = matches!(
                        self.ctrl.vpn_state,
                        VpnState::PeerConnected | VpnState::AdapterReady
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new("Configurações").frame(false))
                            .clicked()
                        {
                            self.show_settings = !self.show_settings;
                        }
                        if self.ctrl.core.manifest.is_some()
                            && ui.button("Convite e membros").clicked()
                        {
                            self.show_invite_modal = true;
                        }
                        let label = if ready {
                            "•  VPN ativa"
                        } else {
                            "•  Verificar VPN"
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label).color(if ready {
                                    STATUS_OK
                                } else {
                                    STATUS_WARN
                                }))
                                .frame(false),
                            )
                            .on_hover_text(self.ctrl.vpn_state.label_pt())
                            .clicked()
                        {
                            self.ctrl.refresh_vpn();
                            self.show_settings = true;
                        }
                    });
                });
            });
    }

    fn render_onboarding(&mut self, ctx: &egui::Context) {
        let compact = (!self.ctrl.saved_groups.is_empty() && ctx.screen_rect().height() < 790.)
            || ctx.screen_rect().height() < 630.
            || ctx.screen_rect().width() < 900.;
        let margin = if compact { 20 } else { 44 };
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(BG_CANVAS).inner_margin(Margin::symmetric(margin,16)))
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    let height=ui.available_height();
                    ui.add_space(if compact {0.} else {(height*0.06).min(52.)});
                    let nickname=self.ctrl.core.local_nickname.clone();let nick=nickname.trim();
                    ui.add(egui::Label::new(RichText::new(format!("Oi, {nick}.")).family(egui::FontFamily::Name("heading".into())).size(if compact {30.}else{43.}).strong()).truncate());
                    let info=if self.ctrl.active_adapter.is_some() {"Crie seu grupo ou entre com um convite dos seus amigos."} else {"Confira o Radmin VPN nas configurações para se conectar aos amigos."};
                    ui.label(RichText::new(info).size(if compact {15.}else{18.}).color(TEXT_MUTED));
                    if let Some(warn)=&self.ctrl.config_warning {ui.colored_label(STATUS_WARN,warn);}
                    ui.add_space(if compact {10.}else{32.});
                    if !self.ctrl.saved_groups.is_empty(){
                        ui.label(heading("Meus grupos",19.));
                        ui.add_space(4.);
                        let mut selected=None;
                        ui.horizontal_wrapped(|ui|{
                            for (idx,group) in self.ctrl.saved_groups.iter().enumerate(){
                                let text=format!("{}    ›",group.body.group_name);
                                if ui.add_sized([182.,46.],option_button(&text,false).truncate()).on_hover_text(format!("{} · {}",group.body.group_name,group.body.group_id)).clicked(){selected=Some(idx);}
                            }
                        });
                        if let Some(idx)=selected{self.ctrl.open_saved(idx);}
                        ui.add_space(18.);
                    }
                    if self.ctrl.pending_invite_sent.is_some() && ui.button("Cancelar solicitação").clicked(){self.ctrl.home();}
                    ui.spacing_mut().item_spacing.x=if compact {14.} else {24.};
                    ui.columns(2, |cols| {
                        let choices = [
                            (Entry::Create,&self.group,"Criar um grupo","Escolha um nome e convide seus amigos.","Criar grupo",Color32::from_rgb(53,33,44),PEACH),
                            (Entry::Join,&self.ticket,"Entrar com convite","Cole o código que você recebeu.","Usar convite",Color32::from_rgb(40,32,63),Color32::from_rgb(199,175,255))
                        ];
                        for (ui,(entry,art,title,description,action,fill,tint)) in cols.iter_mut().zip(choices) {
                            let card=Frame::NONE.fill(fill).corner_radius(23).inner_margin(Margin::same(if compact {14}else{25}))
                            .stroke(Stroke::new(1_f32,tint.gamma_multiply(0.32)))
                            .show(ui,|ui|{
                                ui.vertical_centered(|ui|{
                                    let h=if compact {78.}else{(height*0.235).clamp(110.,180.).min(ui.available_width()*150./370.)};
                                    ui.image((art.id(),Vec2::new(h*370./150.,h)));
                                    ui.add_space(if compact {0.}else{9.});
                                    ui.label(RichText::new(title).family(egui::FontFamily::Name("heading".into())).size(if compact {23.} else {30.}).strong());
                                    ui.label(RichText::new(description).size(if compact {14.}else{16.}).color(TEXT_MUTED));
                                    ui.add_space(if compact {8.}else{27.});
                                    let width=(ui.available_width()*0.78).min(330.);
                                    if ui.add_sized([width,if compact {39.}else{48.}],egui::Button::new(RichText::new(action).family(egui::FontFamily::Name("heading".into())).color(BG_CANVAS).size(17.).strong()).fill(tint).corner_radius(24)).clicked(){
                                        self.entry=Some(entry);
                                    }
                                });
                            });
                            if card.response.interact(egui::Sense::click()).clicked(){self.entry=Some(entry);}
                        }
                    });
                    ui.add_space(if compact {10.}else{30.});
                    ui.spacing_mut().item_spacing.x=10.;
                    ui.horizontal(|ui|{
                        ui.image((self.profile.id(),Vec2::splat(32.)));
                        ui.add(egui::Label::new(RichText::new(nick).size(16.)).truncate());
                        if ui.add(egui::Button::new(RichText::new("Editar perfil").color(PEACH)).frame(false)).clicked(){self.show_settings=true;}
                        if !compact {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{
                                ui.colored_label(TEXT_MUTED,"Você só transmite depois de escolher e confirmar uma tela.");
                            });
                        }
                    });
                });
            });
        if let Some(entry) = self.entry {
            let response = egui::Modal::new(egui::Id::new("entrada"))
                .frame(
                    Frame::window(&ctx.style())
                        .inner_margin(22)
                        .corner_radius(18),
                )
                .show(ctx, |ui| {
                    ui.set_width(418.);
                    ui.heading(if entry == Entry::Join {
                        "Entrar com convite"
                    } else {
                        "Criar um grupo"
                    });
                    ui.label("Seu apelido local:");
                    ui.add(
                        TextEdit::singleline(&mut self.onboarding_nick)
                            .desired_width(f32::INFINITY)
                            .hint_text("Ex.: Gabriel"),
                    );
                    ui.label(
                        RichText::new(format!(
                            "Fingerprint local: {}",
                            self.ctrl.core.local_peer_id.fingerprint()
                        ))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);

                    if entry == Entry::Create {
                        ui.label("Nome do grupo:");
                        ui.add(
                            TextEdit::singleline(&mut self.onboarding_group_name)
                                .desired_width(f32::INFINITY)
                                .hint_text("Ex.: Amigos"),
                        );
                        ui.label(
                            RichText::new(
                                "Salas fixas criadas inicialmente: Geral, Jogos e Desenvolvimento.",
                            )
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        if primary_button(ui, "Criar grupo e entrar").clicked() {
                            let g = self.onboarding_group_name.clone();
                            let n = self.onboarding_nick.clone();
                            self.ctrl.create_group(&g, &n);
                        }
                    } else {
                        ui.label("Cole o convite (SINCRO1:...):");
                        ui.add(
                            TextEdit::multiline(&mut self.onboarding_invite_text)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        );
                        if let Ok(preview) =
                            InviteToken::decode_string(&self.onboarding_invite_text)
                        {
                            ui.label(
                                RichText::new(format!(
                                    "Grupo: {} · IP inicial: {}",
                                    preview.group_name, preview.bootstrap_addr
                                ))
                                .color(STATUS_OK)
                                .size(12.5),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "Confira o fingerprint do proprietário com seu amigo: {}",
                                    preview.owner_id.fingerprint()
                                ))
                                .monospace()
                                .size(11.5)
                                .color(STATUS_WARN),
                            );
                        }
                        ui.add_space(8.0);
                        if primary_button(ui, "Solicitar entrada no grupo").clicked() {
                            let inv = self.onboarding_invite_text.clone();
                            let nick = self.onboarding_nick.clone();
                            self.ctrl.join_with_invite(&inv, &nick);
                            self.entry = None;
                        }
                    }
                    if ui.button("Voltar").clicked() {
                        self.entry = None;
                    }
                });
            if response.should_close() || self.ctrl.core.manifest.is_some() {
                self.entry = None;
            }
        }
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .exact_width((ctx.screen_rect().width() * 0.245).clamp(218., 280.))
            .resizable(false)
            .frame(
                Frame::NONE
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::same(17))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    if let Some(group) = &self.ctrl.core.manifest {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&group.body.group_name)
                                    .family(egui::FontFamily::Name("heading".into()))
                                    .size(23.)
                                    .strong(),
                            )
                            .truncate(),
                        );
                        ui.add_space(19.);
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("SALAS").strong().color(TEXT_MUTED).size(12.5));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.ctrl.core.is_owner()
                                && ui
                                    .small_button("+")
                                    .on_hover_text("Criar sala fixa")
                                    .clicked()
                            {
                                self.new_room_name.clear();
                                self.show_create_fixed_modal = true;
                            }
                        });
                    });
                    ui.add_space(4.0);

                    let fixed_rooms = self
                        .ctrl
                        .core
                        .manifest
                        .as_ref()
                        .map(|m| m.body.fixed_rooms.clone())
                        .unwrap_or_default();
                    for room in fixed_rooms {
                        let active = self.ctrl.core.active_room == Some(room.room_id);
                        let count = self.ctrl.room_participant_count(room.room_id);
                        let label = if count > 0 {
                            format!("{} · {count}", room.name)
                        } else {
                            room.name.clone()
                        };
                        ui.horizontal(|ui| {
                            let owner = self.ctrl.core.is_owner();
                            let width = ui.available_width() - if owner { 50. } else { 0. };
                            let color = if active { PEACH } else { TEXT_PRIMARY };
                            if ui
                                .add_sized(
                                    [width, 40.],
                                    egui::Button::new(
                                        RichText::new(format!("#   {label}"))
                                            .color(color)
                                            .size(16.),
                                    )
                                    .truncate()
                                    .fill(if active {
                                        Color32::from_rgb(63, 42, 56)
                                    } else {
                                        BG_SIDEBAR
                                    })
                                    .corner_radius(10),
                                )
                                .clicked()
                                && !active
                            {
                                self.ctrl.join_room(room.room_id);
                            }
                            if owner {
                                ui.menu_button("•••", |ui| {
                                    if ui.button("Renomear sala").clicked() {
                                        self.rename_room_target =
                                            Some((room.room_id, room.name.clone()));
                                        ui.close_menu();
                                    }
                                    if ui.button("Excluir sala").clicked() {
                                        self.ctrl.delete_fixed_room(room.room_id);
                                        ui.close_menu();
                                    }
                                });
                            }
                        });
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Temporary rooms
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("TEMPORÁRIAS")
                                .strong()
                                .color(TEXT_MUTED)
                                .size(12.5),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("+")
                                .on_hover_text("Criar sala temporária")
                                .clicked()
                            {
                                self.new_room_name.clear();
                                self.show_create_temp_modal = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let temp_rooms: Vec<_> = self
                        .ctrl
                        .core
                        .temp_rooms
                        .values()
                        .map(|t| t.definition.clone())
                        .collect();
                    if temp_rooms.is_empty() {
                        ui.label(
                            RichText::new("Nenhuma sala temporária ativa")
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    } else {
                        for room in temp_rooms {
                            let active = self.ctrl.core.active_room == Some(room.room_id);
                            let count = self.ctrl.room_participant_count(room.room_id);
                            let label = format!("{} · {count}", room.name);
                            if ui.selectable_label(active, label).clicked() && !active {
                                self.ctrl.join_room(room.room_id);
                            }
                        }
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Friends presence
                    ui.label(
                        RichText::new("AMIGOS DO GRUPO")
                            .strong()
                            .color(TEXT_MUTED)
                            .size(12.5),
                    );
                    ui.add_space(4.0);

                    // Local user row
                    ui.horizontal(|ui| {
                        ui.image((self.profile.id(), Vec2::splat(32.)));
                        ui.label(format!("{} (você)", self.ctrl.core.local_nickname));
                        if self
                            .ctrl
                            .core
                            .active_room
                            .and_then(|id| self.ctrl.core.room(id))
                            .is_some_and(|room| room.leader == self.ctrl.core.local_peer_id)
                        {
                            ui.colored_label(PEACH, "Líder");
                        }
                        if self.ctrl.core.active_local_stream().is_some() {
                            ui.label(
                                RichText::new("AO VIVO")
                                    .color(ACCENT_WINE)
                                    .strong()
                                    .size(11.0),
                            );
                        }
                    });

                    let peers: Vec<_> = self.ctrl.core.peers.values().cloned().collect();

                    let room = self
                        .ctrl
                        .core
                        .active_room
                        .and_then(|id| self.ctrl.core.room(id))
                        .cloned();
                    for peer in peers {
                        let here = room
                            .as_ref()
                            .is_some_and(|r| self.ctrl.core.present(peer.peer_id, r.room_id));
                        let leader = room.as_ref().map(|r| r.leader);
                        let can_manage = here && leader == Some(self.ctrl.core.local_peer_id);
                        let status = match peer.status {
                            PeerStatus::Online if here => "Nesta sala",
                            PeerStatus::Online => "Online",
                            PeerStatus::Suspect => "Reconectando",
                            _ => "Offline",
                        };
                        let color = if here { STATUS_OK } else { TEXT_MUTED };
                        let role = if leader == Some(peer.peer_id) {
                            " · Líder"
                        } else {
                            ""
                        };
                        let label = format!(
                            "•  {}{role}{}",
                            peer.nickname,
                            if peer.publishing.is_some() {
                                " · Ao vivo"
                            } else {
                                ""
                            }
                        );
                        let response = ui
                            .add_sized(
                                [ui.available_width(), 34.],
                                egui::Button::new(RichText::new(label).color(color))
                                    .truncate()
                                    .frame(false),
                            )
                            .on_hover_text(format!(
                                "{} · {status} · Botão direito para opções",
                                peer.nickname
                            ));
                        response.context_menu(|ui| {
                            ui.label(&peer.nickname);
                            ui.colored_label(TEXT_MUTED, status);
                            if let Some(rtt) = peer.rtt_ms {
                                ui.label(format!("Latência de {rtt} ms"));
                            }
                            if ui.button("Copiar apelido").clicked() {
                                ui.ctx().copy_text(peer.nickname.clone());
                                ui.close_menu();
                            }
                            if here && let Some(stream) = &peer.publishing {
                                if ui.button("Assistir à tela").clicked() {
                                    self.ctrl.watch_stream(stream.stream_id);
                                    ui.close_menu();
                                }
                                if can_manage && ui.button("Interromper transmissão").clicked() {
                                    self.ctrl.cut_stream(peer.peer_id);
                                    ui.close_menu();
                                }
                            }
                            if can_manage && ui.button("Passar liderança").clicked() {
                                self.ctrl.pass_leader(peer.peer_id);
                                ui.close_menu();
                            }
                        });
                    }
                    if !self.ctrl.core.peers.is_empty() {
                        ui.small("Botão direito em um amigo para ver opções.");
                    }

                    // Pending approval requests (owner only)
                    if self.ctrl.core.is_owner() && !self.ctrl.core.pending_applicants.is_empty() {
                        ui.add_space(12.0);
                        ui.separator();
                        ui.label(
                            RichText::new("Pedidos pendentes")
                                .strong()
                                .color(STATUS_WARN)
                                .size(12.5),
                        );
                        let apps: Vec<_> = self
                            .ctrl
                            .core
                            .pending_applicants
                            .values()
                            .cloned()
                            .collect();
                        for app in apps {
                            Frame::NONE
                                .fill(BG_SURFACE)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(&app.nickname).strong());
                                    ui.label(
                                        RichText::new(app.peer_id.fingerprint())
                                            .monospace()
                                            .size(10.5)
                                            .color(TEXT_MUTED),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui.button("Aprovar").clicked() {
                                            self.ctrl.approve_applicant(app.peer_id);
                                        }
                                        if ui.button("Recusar").clicked() {
                                            self.ctrl.reject_applicant(app.peer_id);
                                        }
                                    });
                                });
                        }
                    }
                });
            });
    }

    fn render_main_stage(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(BG_CANVAS).inner_margin(Margin::same(
                if ctx.screen_rect().width() < 900. {
                    14
                } else {
                    26
                },
            )))
            .show(ctx, |ui| {
                // Config recovery warning banner if any.
                if let Some(warn) = self.ctrl.config_warning.clone() {
                    Frame::NONE
                        .fill(Color32::from_rgb(70, 32, 38))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(warn).color(TEXT_PRIMARY));
                                if ui.small_button("Fechar aviso").clicked() {
                                    self.ctrl.config_warning = None;
                                }
                            });
                        });
                    ui.add_space(8.0);
                }

                // Persistent active-sharing banner with prominent Stop button.
                if let Some(local_stream) = self.ctrl.core.active_local_stream().cloned() {
                    let viewer_count = self.ctrl.core.local_subscribers.len();
                    let metrics = self
                        .ctrl
                        .metrics
                        .lock()
                        .map(|m| m.clone())
                        .unwrap_or_default();
                    Frame::NONE
                        .fill(Color32::from_rgb(56, 18, 34))
                        .stroke(Stroke::new(1.0_f32, ACCENT_WINE))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("• TRANSMITINDO")
                                        .strong()
                                        .color(Color32::from_rgb(255, 110, 140)),
                                );
                                ui.label(format!(
                                    "{} · {} espectadores · {:.0}/{} FPS · {} kbps ({})",
                                    local_stream.source_label,
                                    viewer_count,
                                    metrics.tx_fps,
                                    local_stream.fps,
                                    metrics.tx_kbps,
                                    if metrics.encoder_hardware { "HW" } else { "SW" }
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if danger_button(ui, "Parar transmissão").clicked() {
                                            self.ctrl.stop_local_share();
                                        }
                                        let mut prev = self.ctrl.local_preview_enabled;
                                        if ui.checkbox(&mut prev, "Prévia local").changed() {
                                            self.ctrl.set_local_preview(prev);
                                        }
                                    },
                                );
                            });
                        });
                    if self.ctrl.sending_audio() {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                STATUS_WARN,
                                self.audio_app
                                    .as_ref()
                                    .map(|a| {
                                        if self.sound_mode == SoundMode::Only {
                                            format!("Som apenas de {}", a.name)
                                        } else {
                                            format!("Som do PC • exceto {}", a.name)
                                        }
                                    })
                                    .unwrap_or_else(|| "Som do PC ativo".into()),
                            );
                            if ui.button("Desligar som enviado").clicked() {
                                self.ctrl.stop_audio();
                            }
                        });
                    }
                    ui.add_space(8.0);
                }

                let Some(room_id) = self.ctrl.core.active_room else {
                    let size = Vec2::new(
                        ui.available_width(),
                        ui.available_height().min(ui.available_width() * 0.63),
                    );
                    self.cinema(ui, size, "Escolha uma sala para começar", false);
                    ui.add_space(12.);
                    ui.colored_label(
                        TEXT_MUTED,
                        "Entrar na sala não inicia a captura da sua tela.",
                    );
                    return;
                };

                let room_name = self
                    .ctrl
                    .core
                    .manifest
                    .as_ref()
                    .and_then(|m| {
                        m.body
                            .fixed_rooms
                            .iter()
                            .find(|r| r.room_id == room_id)
                            .map(|r| r.name.clone())
                    })
                    .or_else(|| {
                        self.ctrl
                            .core
                            .temp_rooms
                            .get(&room_id)
                            .map(|t| format!("{} (temporária)", t.definition.name))
                    })
                    .unwrap_or_else(|| "Sala".into());

                let participants = self.ctrl.core.participants_in_room(room_id);

                if !self.fullscreen {
                    ui.horizontal(|ui| {
                        ui.heading(
                            RichText::new(&room_name)
                                .family(egui::FontFamily::Name("heading".into()))
                                .color(TEXT_PRIMARY)
                                .size(27.0),
                        );
                        ui.label(
                            RichText::new(format!("{} na sala", participants.len()))
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Sair da sala").clicked() {
                                self.ctrl.leave_room();
                            }
                        });
                    });
                    ui.add_space(8.0);
                }

                let viewing = self.ctrl.core.currently_viewing_stream();
                let show_video = self.video_active();
                let streams = self.ctrl.available_streams_in_active_room();
                let remote = streams.iter().find(|(_, _, local)| !local);
                let footer_reserve = if self.fullscreen {
                    50.
                } else if remote.is_some() {
                    142.
                } else {
                    90.
                };
                let player_height = (ui.available_height() - footer_reserve).max(80.);
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), player_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if show_video {
                            let m = self
                                .ctrl
                                .metrics
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            let rtt_txt = self
                                .ctrl
                                .viewer_publisher
                                .and_then(|pid| self.ctrl.core.peers.get(&pid))
                                .and_then(|p| p.rtt_ms)
                                .map(|r| format!(" · RTT {r} ms"))
                                .unwrap_or_default();
                            let overlay = if self.ctrl.local_preview_enabled && viewing.is_none() {
                                format!(
                                    "Prévia local · {:.0} FPS · {} kbps ({})",
                                    m.tx_fps,
                                    m.tx_kbps,
                                    if m.encoder_hardware { "HW" } else { "SW" }
                                )
                            } else {
                                format!(
                                    "{}×{} · {:.0} FPS{rtt_txt}",
                                    m.rx_width, m.rx_height, m.rx_fps
                                )
                            };
                            let resp = self.video_view.ui(ui, &self.ctrl.video_slot, &overlay);
                            if resp.double_clicked() {
                                self.toggle_fullscreen(ctx);
                            }
                        } else {
                            let label = if let Some((name, _, _)) = remote {
                                format!("Assistir à tela de {name}")
                            } else if self.ctrl.core.active_local_stream().is_some() {
                                "Sua tela está ao vivo".into()
                            } else {
                                "A sala está aberta".into()
                            };
                            if self.cinema(ui, ui.available_size(), &label, remote.is_some())
                                && let Some((_, info, _)) = remote
                            {
                                self.ctrl.watch_stream(info.stream_id);
                            }
                        }
                    },
                );

                ui.add_space(12.);
                ui.horizontal_wrapped(|ui| {
                    if !self.fullscreen
                        && self.ctrl.core.active_local_stream().is_none()
                        && primary_button(ui, "Compartilhar tela").clicked()
                    {
                        self.ctrl.refresh_capture_sources();
                        self.selected_source_idx = 0;
                        self.share_preset = self.ctrl.settings.default_preset;
                        self.sound_mode = SoundMode::Off;
                        self.source_kind = SourceKind::Monitor;
                        self.audio_app = None;
                        self.search_app.clear();
                        self.show_share_modal = true;
                    }
                    if viewing.is_some() && !self.ctrl.sending_audio() {
                        ui.label("Volume");
                        if ui
                            .add(
                                egui::Slider::new(&mut self.ctrl.volume, 0..=100)
                                    .suffix("%")
                                    .text(""),
                            )
                            .changed()
                        {
                            self.ctrl.muted = false;
                        }
                        ui.checkbox(&mut self.ctrl.muted, "Silenciar");
                    }
                    if viewing.is_some() && ui.button("Parar de assistir").clicked() {
                        self.ctrl.stop_viewing();
                        self.video_view.clear();
                    }
                    if (show_video || self.fullscreen)
                        && ui
                            .button(if self.fullscreen {
                                "Sair da tela cheia (Esc)"
                            } else {
                                "Tela cheia"
                            })
                            .clicked()
                    {
                        self.toggle_fullscreen(ctx);
                    }
                    if !show_video && !self.fullscreen && remote.is_none() {
                        let text = match &self.ctrl.core.view_phase {
                            ViewPhase::Ended(msg) | ViewPhase::Failed(msg) => msg.as_str(),
                            _ if self.ctrl.core.active_local_stream().is_some() => {
                                "Prévia desativada"
                            }
                            _ => "Ninguém está transmitindo agora.",
                        };
                        ui.colored_label(TEXT_MUTED, text);
                    }
                });
                if !self.fullscreen && remote.is_some() {
                    ScrollArea::horizontal().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (name, info, local) in streams {
                                if local {
                                    continue;
                                }
                                let selected = viewing == Some(info.stream_id);
                                let status = if selected { "Assistindo" } else { "Assistir" };
                                if ui
                                    .selectable_label(selected, format!("{status} · {name}"))
                                    .on_hover_text(format!(
                                        "{}×{} · {} fps",
                                        info.width, info.height, info.fps
                                    ))
                                    .clicked()
                                    && !selected
                                {
                                    self.ctrl.watch_stream(info.stream_id);
                                }
                            }
                        })
                    });
                }
            });
    }

    fn cinema(&mut self, ui: &mut egui::Ui, size: Vec2, label: &str, live: bool) -> bool {
        let texture = self.landscape.get_or_insert_with(|| {
            artwork(ui.ctx(), "cinema", include_bytes!("../assets/cinema.png"))
        });
        let (area, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let uv = Vec2::splat(0.5);
        let scale = (size.x / texture.size_vec2().x).max(size.y / texture.size_vec2().y);
        let crop = egui::Rect::from_center_size(uv.to_pos2(), size / (texture.size_vec2() * scale));
        egui::Image::new((texture.id(), size))
            .uv(crop)
            .corner_radius(18)
            .paint_at(ui, area);
        let mut clicked = false;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(area)
                .layout(egui::Layout::centered_and_justified(
                    egui::Direction::LeftToRight,
                )),
            |ui| {
                let width = (ui
                    .painter()
                    .layout_no_wrap(label.into(), FontId::proportional(19.), TEXT_PRIMARY)
                    .size()
                    .x
                    + if live { 76. } else { 42. })
                .min(size.x - 16.);
                let rect = egui::Rect::from_center_size(area.center(), Vec2::new(width, 54.));
                if live {
                    clicked = ui
                        .put(
                            rect,
                            egui::Button::new(RichText::new(label).size(19.).color(BG_CANVAS))
                                .fill(PEACH)
                                .corner_radius(27)
                                .truncate(),
                        )
                        .clicked();
                } else {
                    ui.painter().rect_filled(
                        rect,
                        27,
                        Color32::from_rgba_unmultiplied(20, 14, 32, 212),
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(19.),
                        TEXT_PRIMARY,
                    );
                }
            },
        );
        clicked
    }

    fn share_dialog(&mut self, ctx: &egui::Context) {
        if self.ctrl.core.active_room.is_none() {
            self.show_share_modal = false;
            return;
        }
        let modal = egui::Modal::new(egui::Id::new("share"))
            .backdrop_color(Color32::from_black_alpha(184))
            .frame(
                Frame::window(&ctx.style())
                    .inner_margin(24)
                    .corner_radius(22),
            )
            .show(ctx, |ui| {
                ui.set_width(600.);
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), Vec2::splat(36.)));
                    ui.label(heading("Compartilhar tela", 25.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("×").size(22.)).frame(false))
                            .on_hover_text("Fechar")
                            .clicked()
                        {
                            self.show_share_modal = false;
                        }
                    });
                });
                ui.add_space(12.);
                ScrollArea::vertical()
                    .id_salt("share_options")
                    .max_height((ctx.screen_rect().height() - 207.).max(150.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        self.share_source(ui);
                        ui.add_space(14.);
                        self.quality(ui);
                        ui.add_space(16.);
                        self.sound_options(ui);
                        ui.add_space(6.);
                    });
                ui.add_space(12.);
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(
                        RichText::new("Somente pessoas autorizadas")
                            .color(TEXT_MUTED)
                            .size(13.),
                    ))
                    .on_hover_text("Espectadores podem gravar a tela com outros programas.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let start =
                            egui::Button::new(heading("Iniciar transmissão", 16.).color(BG_CANVAS))
                                .min_size(Vec2::new(184., 44.))
                                .fill(PEACH)
                                .corner_radius(14);
                        let source = self
                            .ctrl
                            .share_sources
                            .get(self.selected_source_idx)
                            .filter(|s| s.kind == self.source_kind);
                        use sincro_win::audio::Source;
                        let sound = match self.sound_mode {
                            SoundMode::Off => None,
                            SoundMode::Computer => Some(Source::Computer),
                            SoundMode::Except => self.audio_app.clone().map(Source::Except),
                            SoundMode::Only => self.audio_app.clone().map(Source::Only),
                        };
                        let ready = source.is_some()
                            && (self.sound_mode == SoundMode::Off || sound.is_some());
                        if ui.add_enabled(ready, start).clicked()
                            && let Some(src) = source.cloned()
                        {
                            self.ctrl.start_local_share(src, self.share_preset, sound);
                            self.show_share_modal = false;
                        }
                        if ui.add(egui::Button::new("Cancelar").frame(false)).clicked() {
                            self.show_share_modal = false;
                        }
                    });
                });
            });
        if modal.should_close() {
            self.show_share_modal = false;
        }
    }

    fn share_source(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (kind, label) in [
                (SourceKind::Monitor, "Telas"),
                (SourceKind::Window, "Janelas"),
            ] {
                if ui
                    .selectable_value(&mut self.source_kind, kind, heading(label, 16.))
                    .changed()
                {
                    self.selected_source_idx = usize::MAX;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Atualizar").clicked() {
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
        let count = self
            .ctrl
            .share_sources
            .iter()
            .filter(|s| s.kind == self.source_kind)
            .count();
        if count == 0 {
            ui.colored_label(TEXT_MUTED, "Nenhuma fonte disponível. Tente atualizar.");
        } else {
            let cols = count.min(3) as f32;
            let width = (ui.available_width() - (cols - 1.) * ui.spacing().item_spacing.x) / cols;
            ScrollArea::horizontal()
                .id_salt(("sources", screens))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (n, (idx, src)) in self
                            .ctrl
                            .share_sources
                            .iter()
                            .enumerate()
                            .filter(|(_, s)| s.kind == self.source_kind)
                            .enumerate()
                        {
                            let selected = self.selected_source_idx == idx;
                            let title = if screens {
                                format!(
                                    "Tela {}{}",
                                    n + 1,
                                    if src.is_primary { " · Principal" } else { "" }
                                )
                            } else {
                                src.name.clone()
                            };
                            let button = if screens {
                                option_button(
                                    &format!("{title}\n{} × {}", src.width, src.height),
                                    selected,
                                )
                            } else {
                                option_button(&title, selected).truncate()
                            };
                            if ui
                                .add_sized([width, 64.], button)
                                .on_hover_text(&src.name)
                                .clicked()
                            {
                                self.selected_source_idx = idx;
                            }
                        }
                    });
                });
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.ctrl.settings.capture_cursor, "Mostrar cursor");
            ui.add_space(14.);
            let mut preview = self.ctrl.local_preview_enabled;
            if ui
                .checkbox(&mut preview, "Ver minha prévia")
                .on_hover_text("Usa mais GPU")
                .changed()
            {
                self.ctrl.set_local_preview(preview);
            }
        });
    }

    fn quality(&mut self, ui: &mut egui::Ui) {
        ui.label(heading("Qualidade", 16.));
        let options = [
            VideoPreset::Economico,
            VideoPreset::Leve,
            VideoPreset::Padrao,
            VideoPreset::Fluido,
        ];
        ui.columns(options.len(), |cols| {
            for (col, preset) in cols.iter_mut().zip(options) {
                let selected = self.share_preset == preset;
                let text = format!(
                    "{}p\n{} fps",
                    preset.max_dimensions().1,
                    preset.target_fps()
                );
                let button = option_button(&text, selected);
                if col
                    .add_sized([col.available_width(), 65.], button)
                    .on_hover_text(preset.label())
                    .clicked()
                {
                    self.share_preset = preset;
                }
            }
        });
    }

    fn sound_options(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(heading("Som da transmissão", 16.));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.colored_label(TEXT_MUTED, "Sem microfone");
            });
        });
        let options = [
            (SoundMode::Off, "Sem som"),
            (SoundMode::Computer, "PC inteiro"),
            (SoundMode::Except, "Tudo menos…"),
            (SoundMode::Only, "Só um app"),
        ];
        ui.columns(4, |cols| {
            for (col, (mode, label)) in cols.iter_mut().zip(options) {
                if col
                    .add_sized(
                        [col.available_width(), 46.],
                        option_button(label, self.sound_mode == mode),
                    )
                    .clicked()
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
            ui.add_space(4.);
            ui.horizontal(|ui| {
                ui.spacing_mut().interact_size.y = 38.;
                let label = self
                    .audio_app
                    .as_ref()
                    .map(|a| a.name.trim_end_matches(".exe"))
                    .unwrap_or("Escolha um aplicativo");
                egui::ComboBox::from_id_salt("audio_app")
                    .width(ui.available_width() - 90.)
                    .height(180.)
                    .truncate()
                    .selected_text(heading(label, 16.))
                    .show_ui(ui, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.search_app)
                                .hint_text("Buscar aplicativo"),
                        );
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
                if ui.button("Atualizar").clicked() {
                    self.applications = sincro_win::audio::applications();
                    self.audio_app.take_if(|a| !self.applications.contains(a));
                }
            });
        } else if self.sound_mode == SoundMode::Computer {
            ui.colored_label(STATUS_WARN, "Inclui chamadas e notificações.");
        }
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        if self.show_share_modal {
            self.share_dialog(ctx);
        }
        // Invite & Members modal
        if self.show_invite_modal {
            let mut open = true;
            egui::Window::new("Convite e Membros do Grupo")
                .open(&mut open)
                .collapsible(false)
                .default_width(500.0)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Seu fingerprint: {}",
                            self.ctrl.core.local_peer_id.fingerprint()
                        ))
                        .monospace()
                        .size(12.0),
                    );
                    ui.separator();
                    match self.ctrl.generate_invite_string() {
                        Ok(mut inv) => {
                            ui.label(
                                "Código de convite (sem senha do Radmin e sem chave privada):",
                            );
                            ui.add(
                                TextEdit::multiline(&mut inv)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .interactive(false),
                            );
                            if ui.button("Copiar convite").clicked() {
                                ui.ctx().copy_text(inv);
                                self.ctrl.push_toast("Convite copiado!", false);
                            }
                        }
                        Err(e) => {
                            ui.label(RichText::new(e).color(STATUS_WARN));
                        }
                    }

                    ui.add_space(10.0);
                    ui.label(RichText::new("Membros autorizados:").strong());
                    let members = self
                        .ctrl
                        .core
                        .manifest
                        .as_ref()
                        .map(|m| (m.body.owner_id, m.body.members.clone()))
                        .unwrap_or((self.ctrl.core.local_peer_id, Vec::new()));
                    for m in members.1 {
                        ui.horizontal(|ui| {
                            let role = if m.peer_id == members.0 {
                                " (proprietário)"
                            } else {
                                ""
                            };
                            ui.label(format!("{}{role}", m.nickname));
                            ui.label(
                                RichText::new(m.peer_id.fingerprint())
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                            if self.ctrl.core.is_owner()
                                && m.peer_id != self.ctrl.core.local_peer_id
                                && ui.small_button("Revogar").clicked()
                            {
                                self.ctrl.revoke_member(m.peer_id);
                            }
                        });
                    }
                });
            if !open {
                self.show_invite_modal = false;
            }
        }

        // Settings & Diagnostics modal
        if self.show_settings {
            let mut open = true;
            egui::Window::new("Configurações e Diagnóstico")
                .open(&mut open)
                .collapsible(false)
                .default_width(540.0)
                .show(ctx, |ui| {
                    ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!("Sincro v{}", crate::update::CURRENT));
                            if ui.button("Verificar atualizações").clicked() {
                                self.updater.check();
                            }
                        });
                        ui.label(&self.updater.message);
                        ui.separator();
                        ui.label(RichText::new("Perfil e Interface").strong());
                        ui.horizontal(|ui| {
                            ui.label("Apelido:");
                            ui.text_edit_singleline(&mut self.ctrl.settings.nickname);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Idioma:");
                            ui.label("Português do Brasil (pt-BR)");
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Qualidade padrão");
                            for p in [
                                VideoPreset::Economico,
                                VideoPreset::Leve,
                                VideoPreset::Padrao,
                                VideoPreset::Fluido,
                            ] {
                                ui.selectable_value(
                                    &mut self.ctrl.settings.default_preset,
                                    p,
                                    p.label(),
                                );
                            }
                        });

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new("Radmin VPN e Rede").strong());
                        ui.label(self.ctrl.vpn_state.label_pt());
                        ui.horizontal_wrapped(|ui| {
                            if self.ctrl.radmin_info.installed {
                                if ui.button("Abrir Radmin VPN").clicked() {
                                    let _ = self.ctrl.launch_radmin();
                                }
                            } else {
                                ui.hyperlink_to(
                                    "Baixar Radmin VPN (site oficial)",
                                    "https://www.radmin-vpn.com/br/",
                                );
                            }
                            if ui.button("Reverificar adaptadores").clicked() {
                                self.ctrl.refresh_vpn();
                            }
                        });

                        ui.checkbox(
                            &mut self.ctrl.settings.launch_radmin_on_start,
                            "Abrir Radmin VPN automaticamente ao iniciar (se instalado)",
                        );
                        ui.checkbox(
                            &mut self.ctrl.settings.enable_udp_discovery,
                            "Descoberta UDP na interface VPN (opcional; fallback IP sempre ativo)",
                        );
                        ui.horizontal(|ui| {
                            ui.label("Caminho manual do Radmin (opcional):");
                            ui.text_edit_singleline(&mut self.radmin_path_input);
                        });

                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("Conectar por IP VPN (fallback):")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        ui.horizontal(|ui| {
                            ui.add(
                                TextEdit::singleline(&mut self.manual_ip_input)
                                    .desired_width(135.0)
                                    .hint_text("26.x.x.x"),
                            );
                            if ui.button("Conectar").clicked() {
                                let ip = self.manual_ip_input.clone();
                                self.ctrl.connect_manual_ip(&ip);
                            }
                        });

                        ui.label("Adaptador IPv4 selecionado:");
                        let adapters = self.ctrl.adapters.clone();
                        for adapter in adapters.into_iter().filter(|a| a.is_up && a.looks_like_vpn)
                        {
                            let selected = self
                                .ctrl
                                .active_adapter
                                .as_ref()
                                .is_some_and(|a| a.ipv4 == adapter.ipv4);
                            if ui
                                .selectable_label(
                                    selected,
                                    format!("{} — {}", adapter.friendly_name, adapter.ipv4),
                                )
                                .clicked()
                            {
                                self.ctrl.select_adapter_manually(adapter);
                            }
                        }

                        ui.horizontal(|ui| {
                            ui.label("Portas:");
                            ui.label(format!(
                                "UDP {} (descoberta) · UDP {} (QUIC) · TCP {} (fallback)",
                                self.ctrl.settings.discovery_port,
                                self.ctrl.settings.quic_port,
                                self.ctrl.settings.tcp_fallback_port
                            ));
                        });

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new("Diagnóstico de Hardware (H.264)").strong());
                        ui.label(
                            RichText::new(format!(
                                "Encoders H.264: {}",
                                self.ctrl
                                    .available_encoders
                                    .iter()
                                    .map(|e| format!(
                                        "{} ({})",
                                        e.name,
                                        if e.is_hardware { "HW" } else { "SW" }
                                    ))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Decoders H.264: {}",
                                self.ctrl
                                    .available_decoders
                                    .iter()
                                    .map(|d| format!(
                                        "{} ({})",
                                        d.name,
                                        if d.is_hardware { "HW" } else { "SW" }
                                    ))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(format!(
                                "Pasta de logs locais: {}",
                                self.ctrl.logs_dir().display()
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                        if ui.button("Abrir pasta de logs no Explorer").clicked() {
                            let _ = std::process::Command::new("explorer")
                                .arg(self.ctrl.logs_dir())
                                .spawn();
                        }

                        ui.add_space(10.0);
                        if primary_button(ui, "Salvar configurações").clicked() {
                            self.ctrl.settings.radmin_custom_path =
                                if self.radmin_path_input.trim().is_empty() {
                                    None
                                } else {
                                    Some(self.radmin_path_input.trim().to_string())
                                };
                            self.ctrl.save_settings();
                            self.onboarding_nick = self.ctrl.core.local_nickname.clone();
                            self.ctrl.refresh_vpn();
                            self.show_settings = false;
                        }
                    });
                });
            if !open {
                self.show_settings = false;
            }
        }

        // Create temporary room modal
        if self.show_create_temp_modal {
            let mut open = true;
            egui::Window::new("Nova sala temporária")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label("Nome da sala temporária:");
                    ui.text_edit_singleline(&mut self.new_room_name);
                    ui.label(
                        RichText::new(
                            "Você será o coordenador desta sala. No MVP, ela encerra ao ficar vazia ou quando você sair.",
                        )
                        .size(11.5)
                        .color(TEXT_MUTED),
                    );
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Criar sala").clicked() {
                            let name = self.new_room_name.clone();
                            self.ctrl.create_temp_room(&name);
                            self.show_create_temp_modal = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.show_create_temp_modal = false;
                        }
                    });
                });
            if !open {
                self.show_create_temp_modal = false;
            }
        }

        // Create fixed room modal (owner only)
        if self.show_create_fixed_modal {
            let mut open = true;
            egui::Window::new("Nova sala fixa")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label("Nome da sala fixa:");
                    ui.text_edit_singleline(&mut self.new_room_name);
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Criar e sincronizar").clicked() {
                            let name = self.new_room_name.clone();
                            self.ctrl.create_fixed_room(&name);
                            self.show_create_fixed_modal = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.show_create_fixed_modal = false;
                        }
                    });
                });
            if !open {
                self.show_create_fixed_modal = false;
            }
        }

        // Rename fixed room modal
        if let Some((room_id, mut name_buf)) = self.rename_room_target.clone() {
            let mut open = true;
            let mut done = false;
            egui::Window::new("Renomear sala fixa")
                .open(&mut open)
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.text_edit_singleline(&mut name_buf);
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Salvar nome").clicked() {
                            self.ctrl.rename_fixed_room(room_id, &name_buf);
                            done = true;
                        }
                        if ui.button("Cancelar").clicked() {
                            done = true;
                        }
                    });
                });
            if !open || done {
                self.rename_room_target = None;
            } else {
                self.rename_room_target = Some((room_id, name_buf));
            }
        }
    }

    fn render_toasts(&self, ctx: &egui::Context) {
        if self.ctrl.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::new("sincro_toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-14.0, -14.0))
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    for toast in &self.ctrl.toasts {
                        let bg = if toast.is_error {
                            Color32::from_rgb(92, 24, 44)
                        } else {
                            Color32::from_rgb(38, 41, 52)
                        };
                        Frame::NONE
                            .fill(bg)
                            .stroke(Stroke::new(
                                1.0_f32,
                                if toast.is_error {
                                    ACCENT_WINE
                                } else {
                                    BORDER_SUBTLE
                                },
                            ))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.set_max_width(380.0);
                                ui.label(RichText::new(&toast.text).color(TEXT_PRIMARY).size(12.5));
                            });
                        ui.add_space(4.0);
                    }
                });
            });
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.fullscreen));
    }
}

impl eframe::App for SincroApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.ctrl.poll();
        let video_active = self.video_active();
        if !video_active {
            self.video_view.clear();
        }

        if self.fullscreen && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.toggle_fullscreen(ctx);
        }

        if !self.fullscreen {
            self.render_top_bar(ctx);
        }

        if self.ctrl.core.phase == AppPhase::SetupRequired || self.ctrl.core.manifest.is_none() {
            self.render_onboarding(ctx);
        } else {
            if !self.fullscreen {
                self.render_sidebar(ctx);
            }
            self.render_main_stage(ctx);
        }

        self.render_modals(ctx);
        self.render_toasts(ctx);
        self.updater.show(
            ctx,
            self.ctrl.core.active_local_stream().is_some()
                || self.ctrl.core.currently_viewing_stream().is_some(),
        );

        // Smooth repaint cadence: 30-60 Hz while video active, low CPU (~4 Hz) when idle.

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

fn heading(text: &str, size: f32) -> RichText {
    RichText::new(text)
        .family(egui::FontFamily::Name("heading".into()))
        .size(size)
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(BG_CANVAS).strong())
            .fill(PEACH)
            .min_size(Vec2::new(0., 38.))
            .corner_radius(CornerRadius::same(6)),
    )
}

fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
            .fill(ACCENT_WINE)
            .corner_radius(CornerRadius::same(6)),
    )
}

fn apply_theme(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut heading = fonts.families[&egui::FontFamily::Proportional].clone();
    if let Some(bytes) = std::env::var_os("WINDIR")
        .and_then(|dir| std::fs::read(std::path::PathBuf::from(dir).join("Fonts/seguisb.ttf")).ok())
    {
        fonts
            .font_data
            .insert("semibold".into(), egui::FontData::from_owned(bytes).into());
        heading.insert(0, "semibold".into());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name("heading".into()), heading);
    ctx.set_fonts(fonts);
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_SIDEBAR;
    visuals.panel_fill = BG_CANVAS;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.extreme_bg_color = Color32::from_rgb(14, 15, 19);
    visuals.selection.bg_fill = Color32::from_rgb(86, 51, 87);
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(68, 54, 82);
    visuals.widgets.active.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(74, 55, 88);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(82, 57, 90);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, BORDER_SUBTLE);
    visuals.window_corner_radius = CornerRadius::same(16);
    visuals.window_stroke = Stroke::new(1_f32, BORDER_SUBTLE);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(15.));
    ctx.set_style(style);
}
