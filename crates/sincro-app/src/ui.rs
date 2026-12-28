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

const BG_CANVAS: Color32 = Color32::from_rgb(20, 21, 25);
const BG_SIDEBAR: Color32 = Color32::from_rgb(27, 29, 35);
const BG_SURFACE: Color32 = Color32::from_rgb(35, 38, 46);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(52, 56, 68);
const ACCENT_PURPLE: Color32 = Color32::from_rgb(138, 79, 255);
const ACCENT_WINE: Color32 = Color32::from_rgb(159, 28, 68);
const STATUS_OK: Color32 = Color32::from_rgb(62, 198, 134);
const STATUS_WARN: Color32 = Color32::from_rgb(232, 179, 68);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(242, 244, 248);
const TEXT_MUTED: Color32 = Color32::from_rgb(152, 159, 176);

pub struct SincroApp {
    ctrl: AppController,
    video_view: VideoView,
    fullscreen: bool,

    // Onboarding / dialogs state
    onboarding_nick: String,
    onboarding_group_name: String,
    onboarding_invite_text: String,
    onboarding_tab_join: bool,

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
            video_view: VideoView::default(),
            fullscreen: false,
            onboarding_nick,
            onboarding_group_name: "Amigos".into(),
            onboarding_invite_text: String::new(),
            onboarding_tab_join: false,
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
            radmin_path_input,
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_bar")
            .frame(
                Frame::NONE
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::symmetric(14, 10))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("SINCRO")
                            .strong()
                            .size(16.0)
                            .color(ACCENT_PURPLE),
                    );
                    ui.separator();

                    if let Some(m) = &self.ctrl.core.manifest {
                        ui.label(
                            RichText::new(format!("Grupo: {}", m.body.group_name))
                                .color(TEXT_PRIMARY)
                                .strong(),
                        );
                        ui.separator();
                    }

                    let (vpn_color, vpn_prefix) = match &self.ctrl.vpn_state {
                        VpnState::PeerConnected | VpnState::AdapterReady => (STATUS_OK, "[OK]"),
                        VpnState::Starting | VpnState::InstalledStopped => (STATUS_WARN, "[!]"),
                        _ => (ACCENT_WINE, "[OFF]"),
                    };
                    let ip_note = self
                        .ctrl
                        .active_adapter
                        .as_ref()
                        .map(|a| format!(" ({})", a.ipv4))
                        .unwrap_or_default();
                    ui.label(
                        RichText::new(format!(
                            "{vpn_prefix} {}{ip_note}",
                            self.ctrl.vpn_state.label_pt()
                        ))
                        .color(vpn_color)
                        .size(13.0),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Configurações").clicked() {
                            self.show_settings = !self.show_settings;
                        }
                        if self.ctrl.core.manifest.is_some()
                            && ui.button("Convite e Membros").clicked()
                        {
                            self.show_invite_modal = true;
                        }
                        if ui.button("Atualizar VPN").clicked() {
                            self.ctrl.refresh_vpn();
                        }
                    });
                });
            });
    }

    fn render_onboarding(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(BG_CANVAS).inner_margin(Margin::same(24)))
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.set_max_width(680.0);
                        ui.add_space(12.0);
                        ui.heading(
                            RichText::new("Bem-vindo ao Sincro")
                                .size(24.0)
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(
                                "Compartilhamento privado de monitor ou janela entre amigos sobre Radmin VPN — 100% nativo, sem servidor público e sem áudio.",
                            )
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(16.0);
                    });

                    ui.columns(2, |cols| {
                        // Left card: Radmin VPN & adapter setup
                        Frame::NONE
                            .fill(BG_SIDEBAR)
                            .corner_radius(CornerRadius::same(8))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .inner_margin(Margin::same(16))
                            .show(&mut cols[0], |ui| {
                                ui.label(
                                    RichText::new("1. Rede privada (Radmin VPN)")
                                        .strong()
                                        .size(15.0)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(6.0);
                                ui.label(format!("Status: {}", self.ctrl.vpn_state.label_pt()));
                                ui.label(
                                    RichText::new(format!(
                                        "Radmin instalado: {} · Em execução: {}",
                                        if self.ctrl.radmin_info.installed { "Sim" } else { "Não" },
                                        if self.ctrl.radmin_info.running { "Sim" } else { "Não" }
                                    ))
                                    .color(TEXT_MUTED)
                                    .size(12.5),
                                );
                                ui.add_space(8.0);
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
                                    "Abrir Radmin VPN ao iniciar o Sincro (quando instalado)",
                                );

                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new("Adaptador IPv4 vinculado (nunca 0.0.0.0):")
                                        .size(12.5)
                                        .color(TEXT_MUTED),
                                );
                                let adapters = self.ctrl.adapters.clone();
                                if adapters.is_empty() {
                                    ui.label(
                                        RichText::new("Nenhum adaptador IPv4 ativo detectado.")
                                            .color(STATUS_WARN),
                                    );
                                } else {
                                    for adapter in adapters {
                                        let selected = self
                                            .ctrl
                                            .active_adapter
                                            .as_ref()
                                            .is_some_and(|a| a.ipv4 == adapter.ipv4);
                                        let tag = if adapter.looks_like_radmin {
                                            " [Radmin]"
                                        } else if adapter.looks_like_vpn {
                                            " [VPN]"
                                        } else {
                                            ""
                                        };
                                        let label = format!(
                                            "{}{tag} — {}",
                                            adapter.friendly_name, adapter.ipv4
                                        );
                                        if ui.selectable_label(selected, label).clicked() {
                                            self.ctrl.select_adapter_manually(adapter);
                                        }
                                    }
                                }
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(
                                        "O Sincro não instala Radmin Server, não pede senha do Radmin e mantém o Radmin aberto ao sair.",
                                    )
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                                );
                            });

                        // Right card: Identity & Group
                        Frame::NONE
                            .fill(BG_SIDEBAR)
                            .corner_radius(CornerRadius::same(8))
                            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .inner_margin(Margin::same(16))
                            .show(&mut cols[1], |ui| {
                                ui.label(
                                    RichText::new("2. Seu perfil e grupo privado")
                                        .strong()
                                        .size(15.0)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(6.0);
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

                                ui.horizontal(|ui| {
                                    if ui
                                        .selectable_label(!self.onboarding_tab_join, "Criar grupo")
                                        .clicked()
                                    {
                                        self.onboarding_tab_join = false;
                                    }
                                    if ui
                                        .selectable_label(
                                            self.onboarding_tab_join,
                                            "Entrar com convite",
                                        )
                                        .clicked()
                                    {
                                        self.onboarding_tab_join = true;
                                    }
                                });
                                ui.separator();

                                if !self.onboarding_tab_join {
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
                                    }
                                }
                            });
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar")
            .default_width(250.0)
            .min_width(210.0)
            .frame(
                Frame::NONE
                    .fill(BG_SIDEBAR)
                    .inner_margin(Margin::same(12))
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| {
                    // Fixed rooms
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Salas fixas")
                                .strong()
                                .color(TEXT_MUTED)
                                .size(12.5),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.ctrl.core.is_owner() && ui.small_button("+").clicked() {
                                self.new_room_name.clear();
                                self.show_create_fixed_modal = true;
                            }
                        });
                    });
                    if !self.ctrl.core.is_owner() {
                        ui.label(
                            RichText::new("Catálogo editável apenas pelo proprietário")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    }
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
                            if ui.selectable_label(active, label).clicked() {
                                self.ctrl.join_room(room.room_id);
                            }
                            if self.ctrl.core.is_owner() {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Excluir sala")
                                            .clicked()
                                        {
                                            self.ctrl.delete_fixed_room(room.room_id);
                                        }
                                        if ui
                                            .small_button("✎")
                                            .on_hover_text("Renomear sala")
                                            .clicked()
                                        {
                                            self.rename_room_target =
                                                Some((room.room_id, room.name.clone()));
                                        }
                                    },
                                );
                            }
                        });
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Temporary rooms
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Temporárias")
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
                            if ui.selectable_label(active, label).clicked() {
                                self.ctrl.join_room(room.room_id);
                            }
                        }
                    }

                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Friends presence
                    ui.label(
                        RichText::new("Amigos do grupo")
                            .strong()
                            .color(TEXT_MUTED)
                            .size(12.5),
                    );
                    ui.add_space(4.0);

                    // Local user row
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").color(STATUS_OK));
                        ui.label(format!("{} (você)", self.ctrl.core.local_nickname));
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
                    for peer in peers {
                        ui.horizontal(|ui| {
                            let (dot, color) = match peer.status {
                                PeerStatus::Online => ("●", STATUS_OK),
                                PeerStatus::Suspect => ("◐", STATUS_WARN),
                                _ => ("○", TEXT_MUTED),
                            };
                            ui.label(RichText::new(dot).color(color));
                            ui.label(&peer.nickname);
                            if let Some(rtt) = peer.rtt_ms {
                                ui.label(
                                    RichText::new(format!("{rtt}ms"))
                                        .size(11.0)
                                        .color(TEXT_MUTED),
                                );
                            }
                            if peer.publishing.is_some() {
                                ui.label(
                                    RichText::new("AO VIVO")
                                        .color(ACCENT_PURPLE)
                                        .strong()
                                        .size(11.0),
                                );
                            }
                        });
                    }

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
            .frame(Frame::NONE.fill(BG_CANVAS).inner_margin(Margin::same(16)))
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
                                    RichText::new("● TRANSMITINDO")
                                        .strong()
                                        .color(Color32::from_rgb(255, 110, 140)),
                                );
                                ui.label(format!(
                                    "{} · {} espectadores · {:.0} FPS · {} kbps ({})",
                                    local_stream.source_label,
                                    viewer_count,
                                    metrics.tx_fps,
                                    metrics.tx_kbps,
                                    if metrics.encoder_hardware {
                                        "HW"
                                    } else {
                                        "SW"
                                    }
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
                    ui.add_space(8.0);
                }

                let Some(room_id) = self.ctrl.core.active_room else {
                    VideoView::placeholder(
                        ui,
                        "Selecione uma sala na barra lateral",
                        "Entrar em uma sala nunca inicia captura automaticamente. Você só transmite quando escolher uma tela e confirmar.",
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
                        ui.heading(RichText::new(&room_name).color(TEXT_PRIMARY).size(20.0));
                        ui.label(
                            RichText::new(format!("{} participante(s)", participants.len()))
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Sair da sala").clicked() {
                                self.ctrl.leave_room();
                            }
                            if self.ctrl.core.active_local_stream().is_none()
                                && primary_button(ui, "Compartilhar tela").clicked()
                            {
                                self.ctrl.refresh_capture_sources();
                                self.selected_source_idx = 0;
                                self.share_preset = self.ctrl.settings.default_preset;
                                self.show_share_modal = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                }

                // Player viewport
                let footer_reserve = if self.fullscreen { 36.0 } else { 115.0 };
                let player_height = (ui.available_height() - footer_reserve).max(180.0);

                let viewing = self.ctrl.core.currently_viewing_stream();
                let show_video = self.video_active();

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
                            let subtitle = match &self.ctrl.core.view_phase {
                                ViewPhase::Ended(msg) | ViewPhase::Failed(msg) => msg.as_str(),
                                _ => "Escolha uma transmissão abaixo ou clique em Compartilhar tela.",
                            };
                            VideoView::placeholder(
                                ui,
                                "Nenhuma transmissão sendo exibida",
                                subtitle,
                            );
                        }
                    },
                );

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(if self.fullscreen {
                            "Sair da tela cheia (Esc)"
                        } else {
                            "Tela cheia"
                        })
                        .clicked()
                    {
                        self.toggle_fullscreen(ctx);
                    }
                    if viewing.is_some() && ui.button("Parar de assistir").clicked() {
                        self.ctrl.stop_viewing();
                        self.video_view.clear();
                    }
                });

                if !self.fullscreen {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Transmissões disponíveis nesta sala (1 player ativo por vez)")
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                    let streams = self.ctrl.available_streams_in_active_room();
                    if streams.is_empty() {
                        ui.label(
                            RichText::new("Ninguém está transmitindo agora.")
                                .size(12.5)
                                .color(TEXT_MUTED),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for (owner_nick, info, is_local) in streams {
                                let is_watching = viewing == Some(info.stream_id);
                                Frame::NONE
                                    .fill(BG_SURFACE)
                                    .corner_radius(CornerRadius::same(6))
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if is_watching {
                                            ACCENT_PURPLE
                                        } else {
                                            BORDER_SUBTLE
                                        },
                                    ))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&owner_nick).strong());
                                            ui.label(
                                                RichText::new(format!(
                                                    "{}×{} · {} fps",
                                                    info.width, info.height, info.fps
                                                ))
                                                .size(11.5)
                                                .color(TEXT_MUTED),
                                            );
                                            if is_local {
                                                ui.label(
                                                    RichText::new("Sua tela")
                                                        .color(ACCENT_WINE)
                                                        .size(11.5),
                                                );
                                            } else if is_watching {
                                                ui.label(
                                                    RichText::new("Assistindo")
                                                        .color(STATUS_OK)
                                                        .strong(),
                                                );
                                            } else if ui.button("Assistir").clicked() {
                                                self.ctrl.watch_stream(info.stream_id);
                                            }
                                        });
                                    });
                            }
                        });
                    }
                }
            });
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        // Explicit Share Source Modal
        if self.show_share_modal {
            let mut open = true;
            egui::Window::new("Compartilhar tela (sem áudio)")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(520.0)
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(
                            "Escolha explicitamente qual monitor ou janela compartilhar. O Sincro não captura áudio nem microfone.",
                        )
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Qualidade:");
                        for preset in [
                            VideoPreset::Economico,
                            VideoPreset::Leve,
                            VideoPreset::Padrao,
                        ] {
                            ui.selectable_value(&mut self.share_preset, preset, preset.label());
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(
                            &mut self.ctrl.settings.capture_cursor,
                            "Mostrar cursor do mouse",
                        );
                        let mut preview = self.ctrl.local_preview_enabled;
                        if ui
                            .checkbox(&mut preview, "Pré-visualização local (consome mais GPU)")
                            .changed()
                        {
                            self.ctrl.set_local_preview(preview);
                        }
                        if ui.button("Recarregar lista").clicked() {
                            self.ctrl.refresh_capture_sources();
                        }
                    });

                    ui.separator();
                    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if self.ctrl.share_sources.is_empty() {
                            ui.label("Nenhuma tela ou janela encontrada.");
                        }
                        for (idx, src) in self.ctrl.share_sources.iter().enumerate() {
                            let kind_tag = match src.kind {
                                SourceKind::Monitor => "[Monitor]",
                                SourceKind::Window => "[Janela]",
                            };
                            ui.selectable_value(
                                &mut self.selected_source_idx,
                                idx,
                                format!("{kind_tag} {}", src.name),
                            );
                        }
                    });

                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "Aviso: espectadores autorizados podem gravar a tela usando ferramentas externas no próprio computador.",
                        )
                        .size(11.5)
                        .color(STATUS_WARN),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if primary_button(ui, "Confirmar transmissão").clicked()
                            && let Some(src) =
                                self.ctrl.share_sources.get(self.selected_source_idx).cloned()
                        {
                            self.ctrl.start_local_share(src, self.share_preset);
                            self.show_share_modal = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.show_share_modal = false;
                        }
                    });
                });
            if !open {
                self.show_share_modal = false;
            }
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

        // Settings & Diagnostics modal (strictly ZERO audio fields)
        if self.show_settings {
            let mut open = true;
            egui::Window::new("Configurações e Diagnóstico")
                .open(&mut open)
                .collapsible(false)
                .default_width(540.0)
                .show(ctx, |ui| {
                    ScrollArea::vertical().max_height(460.0).show(ui, |ui| {
                        ui.label(RichText::new("Perfil e Interface").strong());
                        ui.horizontal(|ui| {
                            ui.label("Apelido:");
                            ui.text_edit_singleline(&mut self.ctrl.settings.nickname);
                        });
                        ui.horizontal(|ui| {
                            ui.label("Idioma:");
                            ui.label("Português do Brasil (pt-BR)");
                        });
                        ui.horizontal(|ui| {
                            ui.label("Preset padrão:");
                            for p in [
                                VideoPreset::Economico,
                                VideoPreset::Leve,
                                VideoPreset::Padrao,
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

                        ui.label("Adaptador IPv4 selecionado:");
                        let adapters = self.ctrl.adapters.clone();
                        for adapter in adapters {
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
                        ui.label(
                            RichText::new("Diagnóstico de Hardware (H.264 / Zero Áudio)").strong(),
                        );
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

        // Smooth repaint cadence: 30-60 Hz while video active, low CPU (~4 Hz) when idle.

        ctx.request_repaint_after(if video_active {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(250)
        });
    }

    fn on_exit(&mut self) {
        self.ctrl.shutdown();
    }
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).color(Color32::WHITE).strong())
            .fill(ACCENT_PURPLE)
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
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_SIDEBAR;
    visuals.panel_fill = BG_CANVAS;
    visuals.faint_bg_color = BG_SURFACE;
    visuals.extreme_bg_color = Color32::from_rgb(14, 15, 19);
    visuals.selection.bg_fill = ACCENT_PURPLE;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 52, 66);
    visuals.widgets.active.bg_fill = ACCENT_PURPLE;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(13.5));
    ctx.set_style(style);
}
