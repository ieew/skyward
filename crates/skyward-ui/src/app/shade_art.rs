//! Full-panel controls and the touch lock, above both panes.

use super::*;
use crate::color::mix;
use crate::icons::{Icon, glyph};
use crate::widgets::Caption;

impl App {
    // Keep the two slider cards, button and swipe affordance in reach even
    // on a phone turned sideways. Don't rescale the system status bar.
    fn shade_theme(&self) -> Theme {
        let mut t = self.full_theme();
        let m = t.m;
        let scale = m.px_per_dp.min(m.h as f32 / 410.0).min(m.w as f32 / 280.0);
        t.m = Theme::light(m.w, m.h, scale).m;
        t.m.margin = t.m.margin.max((m.w as f32 - t.m.dp(480.0)) / 2.0);
        t
    }

    /// Tracks at rest, with a half-height inset at each end of travel,
    /// followed by the lock and screenshot buttons. See `widgets::slider_card`.
    pub(super) fn shade_layout(&self) -> (Rect, Rect, Rect, Rect) {
        let m = self.shade_theme().m;
        let w = m.w as f32 - 2.0 * m.margin;
        let top = (m.h as f32 * 0.25).min(m.dp(214.0));
        let pitch = m.dp(55.0) + m.slider_h + m.dp(18.0) + m.card_gap;
        let track = |y| Rect::new(m.margin + m.inner, y + m.dp(55.0), w - 2.0 * m.inner, m.slider_h);
        let bw = (w - m.card_gap) / 2.0;
        let button = |x| Rect::new(x, top + 2.0 * pitch, bw, m.dp(52.0));
        (track(top), track(top + pitch), button(m.margin), button(m.margin + bw + m.card_gap))
    }

    pub(super) fn paint_shade(&self, out: &mut Canvas, f: &Fonts, info: &DeviceInfo, clock: &str) {
        let locked = self.shade.locked;
        if !locked && !self.shade.open && self.shade.offset <= 0.0 {
            return;
        }
        let t = self.shade_theme();
        let (m, p, l) = (t.m, t.pal, self.state.lang);
        let (w, h) = (m.w as f32, m.h as f32);
        let cx = w / 2.0;
        let dy = if locked || self.shade.open {
            self.shade.offset
        } else {
            self.shade.offset - h
        }
        .clamp(-h, 0.0);
        let tint = mix(p.bg, p.accent, if t.dark { 0.22 } else { 0.14 });
        // A cancelled unlock must never briefly expose the page underneath.
        let top = if locked { 0.0 } else { dy };
        out.fill_round_rect_graded(0.0, top, w, h, 0.0, &|y| mix(tint, p.bg, (y - top) / (0.68 * h)));
        let mut status = self.full_theme();
        status.m.status_cy += top;
        widgets::status_bar(out, &status, f, &self.bar(if locked { "" } else { clock }, info), p.status);

        if locked {
            let shift = dy.max(-m.dp(64.0)) * 0.5;
            let cy = h * 0.35 + shift;
            let size = m.dp(88.0).min((w - m.dp(48.0)) / out.text_width(&f.title, clock, 1.0).max(1.0));
            let mark = cy - size * 0.6 - m.dp(30.0);
            out.fill_circle(cx, mark, m.dp(21.0), p.card);
            glyph(out, Icon::Lock, cx, mark, m.dp(29.0), p.accent);
            out.text_center(&f.title, clock, cx, cy, size, p.text);
            let hint = l.among("向上滑动解锁", "向上滑動解鎖", "Swipe up to unlock");
            let y = h - m.dp(66.0) + shift;
            for side in [-1.0, 1.0] {
                out.line(cx, y, cx + side * m.dp(9.0), y + m.dp(5.0), m.stroke, p.accent);
            }
            out.text_center(&f.label, hint, cx, y + m.dp(26.0), m.sub_px, p.text);
        } else {
            let (light, vibration, lock, shot) = self.shade_layout();
            let title = l.among("控制中心", "控制中心", "Control center");
            out.text_vc(&f.title, title, light.x, light.y + dy - m.dp(91.0), m.title_px, p.text, Some(light.w));
            let cards = [
                (
                    light,
                    Caption::Sun,
                    l.pick(texts::settings::SCREEN_BRIGHTNESS),
                    slider_place(self.state.brightness),
                ),
                (vibration, Caption::Vibrate, l.pick(texts::settings::VIBRATION_INTENSITY), self.state.vibration),
            ];
            for (track, caption, label, value) in cards {
                let y = track.y + dy - m.dp(55.0);
                widgets::slider_card(out, &t, f, y, caption, label, value, None);
            }
            for (r, label, capture) in [
                (lock, l.among("锁屏", "鎖定螢幕", "Lock"), false),
                (shot, l.among("截图", "截圖", "Screenshot"), true),
            ] {
                let cy = r.y + dy + r.h / 2.0;
                let size = m.row_title_px.min((r.w - m.dp(40.0)) / out.text_width(&f.heading, label, 1.0).max(1.0));
                let x = r.x + (r.w - out.text_width(&f.heading, label, size)) / 2.0 + m.dp(14.0);
                let ix = x - m.dp(18.0);
                out.fill_round_rect(r.x, r.y + dy, r.w, r.h, m.card_radius, p.card);
                if capture {
                    for dx in [-m.dp(8.0), m.dp(8.0)] {
                        for sy in [-m.dp(8.0), m.dp(8.0)] {
                            out.line(ix + dx, cy + sy, ix + dx * 0.35, cy + sy, m.stroke, p.accent);
                            out.line(ix + dx, cy + sy, ix + dx, cy + sy * 0.35, m.stroke, p.accent);
                        }
                    }
                } else {
                    glyph(out, Icon::Lock, ix, cy, m.icon, p.accent);
                }
                out.text_vc(&f.heading, label, x, cy, size, p.text, None);
            }
        }
        out.fill_round_rect(cx - m.dp(26.0), top + h - m.dp(14.0), m.dp(52.0), m.dp(4.0), m.dp(2.0), p.chevron);
    }
}
