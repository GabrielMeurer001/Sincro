use egui::{
    Align2, Color32, ColorImage, FontId, Rect, Response, Sense, TextureHandle, TextureOptions,
    pos2, vec2,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct VideoSlot {
    latest: Mutex<Option<ColorImage>>,
}

impl VideoSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Replaces any older unrendered frame so the player never displays a lagging queue.
    pub fn put_rgba(&self, width: u32, height: u32, rgba: &[u8]) {
        let expected = (width as usize) * (height as usize) * 4;
        if width == 0 || height == 0 || rgba.len() < expected {
            return;
        }
        let img = ColorImage::from_rgba_unmultiplied(
            [width as usize, height as usize],
            &rgba[..expected],
        );
        if let Ok(mut g) = self.latest.lock() {
            *g = Some(img);
        }
    }

    pub fn take(&self) -> Option<ColorImage> {
        self.latest.lock().ok().and_then(|mut g| g.take())
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.latest.lock() {
            *g = None;
        }
    }
}

#[derive(Default)]
pub struct VideoView {
    texture: Option<TextureHandle>,
}

impl VideoView {
    pub fn clear(&mut self) {
        self.texture = None;
    }

    /// Uploads only the newest decoded frame and paints aspect-fit inside available area.
    pub fn ui(&mut self, ui: &mut egui::Ui, slot: &VideoSlot, overlay: &str) -> Response {
        if let Some(img) = slot.take() {
            match &mut self.texture {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ui.ctx().load_texture(
                        "sincro-video",
                        img,
                        TextureOptions::LINEAR,
                    ));
                }
            }
        }

        let area = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(area, Sense::click());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 6.0, Color32::from_rgb(12, 13, 16));

        if let Some(tex) = &self.texture {
            let size = tex.size_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let scale = (area.width() / size.x).min(area.height() / size.y);
                let rect = Rect::from_center_size(area.center(), size * scale);
                let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(tex.id(), rect, uv, Color32::WHITE);
            }
        } else {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "Aguardando quadros de vídeo...",
                FontId::proportional(15.0),
                Color32::from_rgb(160, 165, 178),
            );
        }

        if !overlay.is_empty() {
            let galley = painter.layout_no_wrap(
                overlay.to_owned(),
                FontId::monospace(12.0),
                Color32::from_rgb(242, 244, 248),
            );
            let pos = area.left_top() + vec2(10.0, 10.0);
            let bg = Rect::from_min_size(pos, galley.size()).expand2(vec2(8.0, 4.0));
            painter.rect_filled(bg, 4.0, Color32::from_black_alpha(185));
            painter.galley(pos, galley, Color32::WHITE);
        }

        response
    }

    pub fn placeholder(ui: &mut egui::Ui, title: &str, subtitle: &str) {
        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 8.0, Color32::from_rgb(18, 19, 24));
        painter.text(
            area.center() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(16.0),
            Color32::from_rgb(230, 233, 240),
        );
        painter.text(
            area.center() + vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            subtitle,
            FontId::proportional(13.0),
            Color32::from_rgb(142, 148, 164),
        );
    }
}
