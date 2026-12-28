use egui::{
    Align2, Color32, ColorImage, FontId, Rect, Response, Sense, TextureHandle, TextureOptions, vec2,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct VideoSlot {
    latest: Mutex<Option<ColorImage>>,
    pub repaint: std::sync::OnceLock<egui::Context>,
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
        let img = ColorImage::from_rgba_premultiplied(
            [width as usize, height as usize],
            &rgba[..expected],
        );
        self.put(img);
    }

    pub fn put_bgra(&self, width: u32, height: u32, bgra: &[u8]) {
        let size = [width as usize, height as usize];
        if bgra.len() != size[0] * size[1] * 4 {
            return;
        }
        let pixels = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[b, g, r, _]| Color32::from_rgb(r, g, b))
            .collect();
        self.put(ColorImage { size, pixels });
    }

    fn put(&self, image: ColorImage) {
        if let Ok(mut slot) = self.latest.lock() {
            let wake = slot.replace(image).is_none();
            drop(slot);
            if wake && let Some(ctx) = self.repaint.get() {
                ctx.request_repaint();
            }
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
        painter.rect_filled(area, 26, crate::style::PANEL);

        if let Some(tex) = &self.texture {
            let size = tex.size_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let scale = (area.width() / size.x).min(area.height() / size.y);
                let rect = Rect::from_center_size(area.center(), size * scale);
                egui::Image::new((tex.id(), rect.size()))
                    .corner_radius(12)
                    .paint_at(ui, rect);
            }
        } else {
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                "Aguardando quadros de vídeo...",
                FontId::proportional(16.0),
                crate::style::MUTED,
            );
        }

        if !overlay.is_empty() {
            let galley = painter.layout_no_wrap(
                overlay.to_owned(),
                FontId::monospace(12.0),
                Color32::from_rgb(242, 244, 248),
            );
            let pos = area.left_top() + vec2(22.0, 18.0);
            let bg = Rect::from_min_size(pos, galley.size()).expand2(vec2(8.0, 4.0));
            painter.rect_filled(bg, 9, Color32::from_black_alpha(185));
            painter.galley(pos, galley, Color32::WHITE);
        }

        response
    }
}
