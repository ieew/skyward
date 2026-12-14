//! Full-panel gestures, before touches are translated into pane coordinates.
use super::*;

#[derive(Default)]
pub(super) struct Shade {
    pub(super) locked: bool,
    pub(super) open: bool,
    pub(super) offset: f32,
    drag: Option<Gesture>,
}

#[derive(Clone, Copy)]
struct Gesture {
    finger: u32,
    x: f32,
    y: f32,
    slider: Option<(Slider, Rect)>,
    tap: Option<Shortcut>,
}

#[derive(Clone, Copy)]
enum Shortcut {
    Lock,
    Screenshot,
}

impl Shade {
    pub(super) fn visible(&self) -> bool {
        self.open || self.locked || self.drag.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.offset = 0.0;
    }
}

impl App {
    pub(super) fn touch_shade(&mut self, ev: Touch, now: u64) -> Option<Vec<Effect>> {
        let mut fx = Vec::new();
        if self.finger.is_some() {
            return None;
        }
        let m = self.full_theme().m;
        if let Touch::Down(finger, x, y) = ev {
            if self.shade.drag.is_some_and(|g| g.finger != finger) {
                return Some(fx);
            }
            self.shade.cancel();
            if !self.shade.visible() && y > m.status_cy + m.status_px / 2.0 {
                return None;
            }
            self.let_keys_go();
            self.fling = None;
            let mut g = Gesture {
                finger,
                x,
                y,
                slider: None,
                tap: None,
            };
            if self.shade.open {
                let (light, motor, lock, shot) = self.shade_layout();
                g.tap = [(lock, Shortcut::Lock), (shot, Shortcut::Screenshot)]
                    .into_iter()
                    .find_map(|(r, action)| r.contains(x, y).then_some(action));
                g.slider = [(Slider::Brightness, light), (Slider::Vibration, motor)]
                    .into_iter()
                    .find(|(_, r)| r.contains(x, y));
            }
            self.shade.drag = Some(g);
        }
        if !self.shade.visible() {
            return None;
        }
        let Some(g) = self.shade.drag.filter(|g| g.finger == ev.finger()) else {
            return Some(fx);
        };
        self.dirty = true;
        match (ev, g.slider) {
            (Touch::Down(_, x, _) | Touch::Move(_, x, _), Some((which, r))) => {
                let level = ((x - r.x - r.h / 2.0) / (r.w - r.h).max(1.0)).clamp(0.0, 1.0);
                match which {
                    Slider::Brightness => self.state.brightness = brightness_at(level),
                    Slider::Vibration => self.state.vibration = level,
                }
                self.refresh();
            }
            (Touch::Move(_, x, y), None) => {
                let (dx, dy) = (x - g.x, y - g.y);
                if dx.hypot(dy) > m.dp(8.0) {
                    self.shade.drag = Some(Gesture { tap: None, ..g });
                }
                self.shade.offset = if dx.abs() > dy.abs() {
                    0.0
                } else if self.shade.locked || self.shade.open {
                    dy.min(0.0)
                } else {
                    dy.max(0.0)
                };
            }
            (Touch::Up(_), _) => {
                let distance = self.shade.offset.abs();
                self.shade.cancel();
                if matches!(g.tap, Some(Shortcut::Screenshot)) {
                    self.shade.open = false;
                    if self.state.vibrate {
                        fx.push(Effect::Haptic);
                    }
                    fx.push(Effect::ScreenshotPage {
                        storage: self.state.place_open(Place::Storage),
                    });
                } else if matches!(g.tap, Some(Shortcut::Lock)) {
                    self.sleep(now);
                    fx.push(Effect::Ticks);
                } else if distance >= m.dp(64.0).min(m.h as f32 * 0.2) {
                    self.shade.open = !self.shade.open && !self.shade.locked;
                    self.shade.locked = false;
                } else if matches!(g.slider, Some((Slider::Vibration, _))) && self.state.vibrate {
                    fx.push(Effect::Haptic);
                }
            }
            (Touch::Down(..), None) => {}
        }
        Some(fx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::*;

    #[test]
    fn capture_dismisses_controls_but_dragging_does_not_capture() {
        let f = fonts();
        let mut app = App::new(Screen::Home, W, H, PPD);
        app.shade.open = true;
        app.state.vibrate = false;
        let (x, y) = app.shade_layout().3.centre();
        app.touch(Touch::Down(0, x, y), &f, 0);
        app.touch(Touch::Move(0, x + 100., y), &f, 10);
        assert!(app.touch(Touch::Up(0), &f, 20).is_empty());
        assert!(app.shade.open);
        app.touch(Touch::Down(0, x, y), &f, 30);
        assert_eq!(app.touch(Touch::Up(0), &f, 40), vec![Effect::ScreenshotPage { storage: false }]);
        assert!(!app.shade.visible());
    }

    #[test]
    fn controls_and_lock_do_not_work_the_page_beneath() {
        let (f, i) = (fonts(), info());
        let mut app = opened(Screen::Settings, &f, &i);
        let mut out = Canvas::new(W, H);
        app.touch(Touch::Down(0, 500., 1.), &f, 0);
        app.touch(Touch::Move(0, 500., 500.), &f, 10);
        app.compose(&mut out, &f, &i, "12:00", 15);
        app.touch(Touch::Up(0), &f, 20);
        assert!(app.shade.open);
        app.compose(&mut out, &f, &i, "12:00", 21);
        let (light, motor, lock, _) = app.shade_layout();
        for r in [light, motor] {
            let (x, y) = r.centre();
            app.touch(Touch::Down(0, x, y), &f, 30);
            app.touch(Touch::Up(0), &f, 31);
        }
        assert_eq!(app.state.brightness, brightness_at(0.5));
        assert_eq!(app.state.vibration, 0.5);
        let (x, y) = lock.centre();
        app.touch(Touch::Down(0, x, y), &f, 40);
        app.touch(Touch::Up(0), &f, 50);
        assert!(!app.display_on());
        press(&mut app, Key::Power, 100);
        app.compose(&mut out, &f, &i, "12:00", 600);
        press(&mut app, Key::Back, 610);
        for (dy, locked) in [(20., true), (500., false)] {
            app.touch(Touch::Down(0, x, y), &f, 700);
            app.touch(Touch::Move(0, x, y - dy), &f, 710);
            app.touch(Touch::Up(0), &f, 720);
            assert_eq!(app.shade.locked, locked);
        }
        assert_eq!(app.screen(), Screen::Settings);
        assert!(!app.shade.visible());
    }
}
