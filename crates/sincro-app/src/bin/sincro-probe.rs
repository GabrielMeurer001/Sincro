use bytes::Bytes;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use sincro_net::{NetCommand, NetConfig, NetEvent, PeerNode};
use sincro_protocol::VideoPreset;
use sincro_protocol::media::{FLAG_IDR, FrameReassembler, fragment_access_unit};
use sincro_win::{
    CaptureSession, H264Decoder, H264Encoder, SourceKind, VpnProvider, list_h264_decoders,
    list_h264_encoders,
};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("all");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let res = match mode {
        "vpn" => rt.block_on(run_vpn_probe()),
        "capture" => run_capture_probe(),
        "codec" => run_codec_probe(),
        "render" => run_render_probe(),
        "network-media" => rt.block_on(run_network_media_probe()),
        "all" => {
            let mut ok = true;
            for (name, r) in [
                ("vpn", rt.block_on(run_vpn_probe())),
                ("capture", run_capture_probe()),
                ("codec", run_codec_probe()),
                ("render", run_render_probe()),
                ("network-media", rt.block_on(run_network_media_probe())),
            ] {
                if let Err(e) = r {
                    eprintln!("[FALHA {name}] {e}");
                    ok = false;
                }
            }
            if ok {
                Ok(())
            } else {
                Err("um ou mais probes E0 falharam".into())
            }
        }
        other => Err(format!(
            "subcomando desconhecido '{other}'. Use: all | vpn | capture | codec | render | network-media"
        )),
    };

    if let Err(e) = res {
        eprintln!("ERRO: {e}");
        std::process::exit(1);
    }
}

async fn run_vpn_probe() -> Result<(), String> {
    println!("=== [E0] vpn-probe ===");
    let install = VpnProvider::inspect_installation(None);
    println!(
        "Radmin instalado: {} | rodando: {} | caminho: {:?}",
        install.installed, install.running, install.exe_path
    );
    let adapters = VpnProvider::enumerate_adapters()?;
    println!("Adaptadores IPv4 detectados ({}):", adapters.len());
    for a in &adapters {
        println!(
            "  - {} | IP={} | Up={} | Radmin={} | VPN={} | Desc={}",
            a.friendly_name, a.ipv4, a.is_up, a.looks_like_radmin, a.looks_like_vpn, a.description
        );
    }
    let selected = VpnProvider::select_adapter(&adapters, None, None);
    let state = VpnProvider::compute_state(&install, selected, false);
    println!("Estado VPN calculado: {:?}", state);

    // Local QUIC handshake verification over loopback (never 0.0.0.0).
    let k1 = SigningKey::generate(&mut OsRng);
    let k2 = SigningKey::generate(&mut OsRng);
    let p1 = k1.verifying_key().to_bytes();
    let p2 = k2.verifying_key().to_bytes();
    let cfg = NetConfig {
        bind_ip: Ipv4Addr::LOCALHOST,
        quic_port: 0,
        tcp_fallback_port: 0,
        discovery_port: 0,
        enable_udp_discovery: false,
        group_id: Some(Uuid::new_v4()),
    };
    let mut n1 = PeerNode::start(k1, cfg.clone(), vec![p1, p2], false)
        .await
        .map_err(|e| e.to_string())?;
    let n2 = PeerNode::start(k2, cfg, vec![p1, p2], false)
        .await
        .map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    n2.send_command(NetCommand::ConnectPeer {
        addr: n1.quic_addr,
        expected_key: Some(p1),
        tcp_fallback: None,
    })
    .await
    .map_err(|e| e.to_string())?;
    let ev = tokio::time::timeout(Duration::from_secs(3), n1.recv_event())
        .await
        .map_err(|_| "timeout QUIC loopback".to_string())?
        .ok_or("canal fechado")?;
    match ev {
        NetEvent::PeerConnected {
            transport,
            max_datagram_size,
            ..
        } => {
            println!(
                "QUIC autenticado (loopback): OK em {:.1} ms | transporte={transport} | max_datagram_size={max_datagram_size:?}",
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        other => return Err(format!("evento inesperado no vpn-probe: {other:?}")),
    }
    let _ = n1.send_command(NetCommand::Shutdown).await;
    let _ = n2.send_command(NetCommand::Shutdown).await;
    Ok(())
}

fn run_capture_probe() -> Result<(), String> {
    println!("=== [E0] capture-probe (WGC real) ===");
    let sources = CaptureSession::list_sources()?;
    let monitors: Vec<_> = sources
        .iter()
        .filter(|s| s.kind == SourceKind::Monitor)
        .collect();
    let windows: Vec<_> = sources
        .iter()
        .filter(|s| s.kind == SourceKind::Window)
        .collect();
    println!(
        "Fontes detectadas: {} monitores, {} janelas",
        monitors.len(),
        windows.len()
    );
    let target = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .copied()
        .ok_or("nenhum monitor encontrado para captura")?;
    println!("Capturando fonte real: {}", target.name);

    let mut session = CaptureSession::start(target, true, 30)?;
    let slot = session.slot();
    let start = Instant::now();
    let mut frames = 0u32;
    let mut last_size = (0u32, 0u32);
    while start.elapsed() < Duration::from_millis(1200) {
        if let Some(frame) = slot.take() {
            frames += 1;
            last_size = (frame.width, frame.height);
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    session.stop();
    let secs = start.elapsed().as_secs_f64();
    println!(
        "WGC concluído: {frames} quadros em {secs:.2} s ({:.1} FPS efetivos, nota: tela estática envia apenas mudanças) | resolução={}x{}",
        frames as f64 / secs,
        last_size.0,
        last_size.1
    );
    if frames == 0 {
        return Err("nenhum quadro recebido pelo WGC".into());
    }
    Ok(())
}

fn run_codec_probe() -> Result<(), String> {
    println!("=== [E0] codec-probe (Media Foundation H.264 real) ===");
    let encoders = list_h264_encoders()?;
    println!("Encoders H.264 encontrados ({}):", encoders.len());
    for e in &encoders {
        println!("  - {} (hardware={})", e.name, e.is_hardware);
    }
    let decoders = list_h264_decoders()?;
    println!("Decoders H.264 encontrados ({}):", decoders.len());
    for d in &decoders {
        println!("  - {} (hardware={})", d.name, d.is_hardware);
    }

    // Grab one real frame from primary monitor (or fallback to synthetic test pattern if static).
    let sources = CaptureSession::list_sources()?;
    let target = sources
        .iter()
        .find(|s| s.kind == SourceKind::Monitor && s.is_primary)
        .or_else(|| sources.iter().find(|s| s.kind == SourceKind::Monitor))
        .ok_or("nenhum monitor")?;
    let mut cap = CaptureSession::start(target, true, 30)?;
    let slot = cap.slot();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut real_frame = None;
    while Instant::now() < deadline {
        if let Some(f) = slot.take() {
            real_frame = Some(f);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cap.stop();
    let base_frame = real_frame.ok_or("não capturou quadro real para o codec-probe")?;

    for preset in [VideoPreset::Leve, VideoPreset::Padrao] {
        let mut encoder = H264Encoder::new(preset, true)?;
        let mut decoder = H264Decoder::new()?;
        let mut encoded_aus = 0u32;
        let mut total_bytes = 0usize;
        let mut decoded_frames = 0u32;
        let mut idr_count = 0u32;
        let mut frame_buf = base_frame.bgra.clone();

        let mut first_ms = 0.0f64;
        let mut steady_start = Instant::now();
        for i in 0..30u32 {
            // Subtle moving bar so encoder produces realistic motion frames.
            let row = ((i * 12) % base_frame.height.max(1)) as usize;
            let row_start = row * (base_frame.width as usize) * 4;
            let row_end = (row_start + (base_frame.width as usize) * 4).min(frame_buf.len());
            for px in frame_buf[row_start..row_end].as_chunks_mut::<4>().0 {
                px[0] = (i * 8) as u8;
                px[1] = 80;
                px[2] = 200;
                px[3] = 255;
            }
            if i == 15 {
                encoder.request_keyframe();
            }
            let f_t0 = Instant::now();
            let aus = encoder.encode_bgra(&frame_buf, base_frame.width, base_frame.height)?;
            for au in aus {
                encoded_aus += 1;
                total_bytes += au.data.len();
                if au.is_idr {
                    idr_count += 1;
                }
                let decs = decoder.decode_annex_b(&au.data)?;
                decoded_frames += decs.len() as u32;
            }
            if i == 0 {
                first_ms = f_t0.elapsed().as_secs_f64() * 1000.0;
                steady_start = Instant::now();
            }
        }
        let steady_ms = steady_start.elapsed().as_secs_f64() * 1000.0;
        println!(
            "Preset {:?}: encoder='{}' (hw={}) | decoder='{}' (hw={}) | frame0={:.1} ms | 29 quadros steady em {:.1} ms ({:.1} ms/quadro) | AUs={} | IDRs={} | decodificados={} | média={} KB/frame",
            preset,
            encoder.name(),
            encoder.is_hardware(),
            decoder.name(),
            decoder.is_hardware(),
            first_ms,
            steady_ms,
            steady_ms / 29.0,
            encoded_aus,
            idr_count,
            decoded_frames,
            (total_bytes / encoded_aus.max(1) as usize) / 1024
        );
        if decoded_frames == 0 {
            return Err(format!(
                "decoder não produziu quadros para preset {preset:?}"
            ));
        }
    }
    Ok(())
}

fn run_render_probe() -> Result<(), String> {
    println!("=== [E0] render-probe (custo de conversão + preparação ColorImage egui) ===");
    for (w, h, label, preset) in [
        (1280u32, 720u32, "720p", VideoPreset::Leve),
        (1920u32, 1080u32, "1080p", VideoPreset::Padrao),
        (1920, 1080, "Fluido", VideoPreset::Fluido),
    ] {
        let mut enc = H264Encoder::new(preset, true)?;
        let fps = preset.target_fps();
        let budget = 1000. / f64::from(fps);
        let mut dec = H264Decoder::new()?;
        let bgra = vec![128u8; (w as usize) * (h as usize) * 4];
        let mut last_au = None;
        for _ in 0..5 {
            if let Some(au) = enc.encode_bgra(&bgra, w, h)?.into_iter().next() {
                last_au = Some(au);
                break;
            }
        }
        let au = last_au.ok_or("sem AU para render-probe")?;
        let t0 = Instant::now();
        let mut rendered = 0u32;
        for _ in 0..fps {
            for frame in dec.decode_annex_b(&au.data)? {
                let last = frame.rgba.last_chunk::<4>().ok_or("quadro vazio")?;
                if (frame.width, frame.height) != (w, h)
                    || last[..3].iter().any(|v| v.abs_diff(128) > 12)
                {
                    return Err(format!(
                        "esperado {w}x{h}, recebido {}x{}, último pixel {:?}",
                        frame.width, frame.height, last
                    ));
                }
                let img = egui::ColorImage::from_rgba_premultiplied(
                    [frame.width as usize, frame.height as usize],
                    &frame.rgba,
                );
                std::hint::black_box(img.pixels.len());
                rendered += 1;
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        if rendered == 0 {
            return Err("nenhum quadro renderizado".into());
        }
        let avg = ms / rendered as f64;
        println!(
            "{label} ({w}x{h}): {rendered} frames decodificados + NV12->RGBA + ColorImage em {:.1} ms ({avg:.2} ms/frame; orçamento {fps}fps = {budget:.1} ms)",
            ms
        );
    }
    Ok(())
}

async fn run_network_media_probe() -> Result<(), String> {
    println!(
        "=== [E0] network-media-probe (fragmentação QUIC + perda injetada + recuperação IDR) ==="
    );
    let stream_id = Uuid::new_v4();
    let mut reasm = FrameReassembler::new(stream_id);
    let now = Instant::now();

    // Frame 1 (IDR) arrives intact.
    let f1 = fragment_access_unit(stream_id, 1, 1, 1000, FLAG_IDR, &[0x11u8; 18_000], 1150)
        .map_err(|e| e.to_string())?;
    let mut f1_done = false;
    for d in &f1 {
        if reasm
            .push_datagram(d, now)
            .map_err(|e| e.to_string())?
            .completed
            .is_some()
        {
            f1_done = true;
        }
    }
    if !f1_done {
        return Err("frame IDR 1 não remontado".into());
    }

    // Frame 2 (P-frame) loses a fragment; Frame 3 arrives after deadline -> triggers needs_keyframe!
    let f2 = fragment_access_unit(stream_id, 1, 2, 2000, 0, &[0x22u8; 6_000], 1150)
        .map_err(|e| e.to_string())?;
    let _ = reasm
        .push_datagram(&f2[0], now)
        .map_err(|e| e.to_string())?;
    let f3 = fragment_access_unit(stream_id, 1, 3, 3000, 0, &[0x33u8; 1_000], 1150)
        .map_err(|e| e.to_string())?;
    let out3 = reasm
        .push_datagram(&f3[0], now + Duration::from_millis(250))
        .map_err(|e| e.to_string())?;
    if !out3.needs_keyframe {
        return Err("perda de fragmento não disparou pedido de IDR".into());
    }

    // Frame 4 (recovery IDR) arrives and clears recovery state.
    let f4 = fragment_access_unit(stream_id, 1, 4, 4000, FLAG_IDR, &[0x44u8; 12_000], 1150)
        .map_err(|e| e.to_string())?;
    let mut f4_ok = false;
    for d in &f4 {
        let out = reasm
            .push_datagram(d, now + Duration::from_millis(260))
            .map_err(|e| e.to_string())?;
        if let Some(frame) = out.completed
            && frame.is_idr
            && !out.needs_keyframe
        {
            f4_ok = true;
        }
    }
    if !f4_ok {
        return Err("frame de recuperação IDR falhou".into());
    }

    // Real QUIC fan-out (1 publisher -> 3 viewers sharing single Arc<Bytes> AU).
    let keys: Vec<SigningKey> = (0..4).map(|_| SigningKey::generate(&mut OsRng)).collect();
    let pubs: Vec<[u8; 32]> = keys.iter().map(|k| k.verifying_key().to_bytes()).collect();
    let group_id = Uuid::new_v4();
    let base_cfg = NetConfig {
        bind_ip: Ipv4Addr::LOCALHOST,
        quic_port: 0,
        tcp_fallback_port: 0,
        discovery_port: 0,
        enable_udp_discovery: false,
        group_id: Some(group_id),
    };
    let mut nodes = Vec::new();
    for k in keys {
        nodes.push(
            PeerNode::start(k, base_cfg.clone(), pubs.clone(), false)
                .await
                .map_err(|e| e.to_string())?,
        );
    }
    let pub_addr = nodes[0].quic_addr;
    let pub_key = pubs[0];
    let viewer_ids: Vec<_> = nodes[1..].iter().map(|n| n.local_peer_id).collect();
    for viewer in &mut nodes[1..] {
        viewer
            .send_command(NetCommand::SetActiveViewStream {
                stream_id: Some(stream_id),
            })
            .await
            .map_err(|e| e.to_string())?;
        viewer
            .send_command(NetCommand::ConnectPeer {
                addr: pub_addr,
                expected_key: Some(pub_key),
                tcp_fallback: None,
            })
            .await
            .map_err(|e| e.to_string())?;
    }
    // Drain PeerConnected on publisher (3 viewers).
    let mut connected = 0;
    for _ in 0..12 {
        if let Ok(Some(NetEvent::PeerConnected { .. })) =
            tokio::time::timeout(Duration::from_secs(2), nodes[0].recv_event()).await
        {
            connected += 1;
            if connected == 3 {
                break;
            }
        }
    }
    if connected != 3 {
        return Err(format!(
            "esperava 3 espectadores conectados, obteve {connected}"
        ));
    }

    let shared_au = Arc::new(Bytes::from(vec![0x77u8; 32_000]));
    nodes[0]
        .send_command(NetCommand::FanoutVideo {
            viewers: viewer_ids,
            stream_id,
            epoch: 1,
            frame_seq: 1,
            capture_pts_us: 999,
            is_idr: true,
            has_sps_pps: true,
            access_unit: shared_au,
        })
        .await
        .map_err(|e| e.to_string())?;

    let mut received_viewers = 0;
    for viewer in &mut nodes[1..] {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(NetEvent::VideoFrameReceived { frame, .. })) =
                tokio::time::timeout(Duration::from_secs(2), viewer.recv_event()).await
                && frame.data.len() == 32_000
            {
                received_viewers += 1;
                break;
            }
        }
    }
    for n in &nodes {
        let _ = n.send_command(NetCommand::Shutdown).await;
    }
    if received_viewers != 3 {
        return Err(format!(
            "apenas {received_viewers}/3 espectadores receberam o fan-out QUIC"
        ));
    }
    println!(
        "network-media-probe: OK (perda -> pedido IDR -> recuperação + fan-out QUIC 1:3 com Arc<Bytes> único)"
    );
    Ok(())
}
