//! A small colour picker: a saturation/brightness square, a hue strip and a hex box.
//! The two areas are generated images under a `mouse_area`; iced has no picker of its
//! own, and its canvas isn't built into this app.

use iced::widget::{column, container, image, mouse_area, row, space, text, text_input};
use iced::{Center, Color, Element, Point};

use crate::app::Message;
use crate::style;
use crate::theme;

const WIDTH: u32 = 240;
const SQUARE: u32 = 140;
const STRIP: u32 = 16;

/// Hue in turns, saturation and brightness, each 0 to 1.
pub type Hsv = [f32; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    Square,
    Hue,
}

#[derive(Debug, Clone)]
pub enum Event {
    /// The cursor is over an area, at this point of it.
    Move(Area, Point),
    Press(Area),
    /// The button came up, or the cursor left the area.
    Release,
    Hex(String),
}

pub struct Picker {
    hsv: Hsv,
    /// What the hex box shows, which may be half typed.
    hex: String,
    cursor: Point,
    dragging: Option<Area>,
    square: image::Handle,
    strip: image::Handle,
}

impl Picker {
    pub fn new(colour: Color) -> Self {
        let hsv = to_hsv(colour);
        Self {
            hsv,
            hex: hex(colour),
            cursor: Point::ORIGIN,
            dragging: None,
            square: square_image(hsv),
            strip: strip_image(hsv),
        }
    }

    /// Takes in an event. Returns the colour if it changed, and whether the choice is
    /// settled (worth saving) rather than still being dragged.
    pub fn update(&mut self, event: Event) -> (Option<String>, bool) {
        match event {
            Event::Move(area, point) => {
                self.cursor = point;
                if self.dragging == Some(area) {
                    return (Some(self.drag(area)), false);
                }
            }
            Event::Press(area) => {
                self.dragging = Some(area);
                return (Some(self.drag(area)), false);
            }
            Event::Release => return (None, self.dragging.take().is_some()),
            Event::Hex(typed) => {
                let colour = theme::hex(&format!("#{}", typed.trim().trim_start_matches('#')));
                self.hex = typed;
                if let Ok(colour) = colour {
                    self.hsv = to_hsv(colour);
                    self.redraw();
                    return (Some(hex(colour)), true);
                }
            }
        }
        (None, false)
    }

    fn drag(&mut self, area: Area) -> String {
        let x = (self.cursor.x / (WIDTH - 1) as f32).clamp(0.0, 1.0);
        match area {
            Area::Square => {
                let y = (self.cursor.y / (SQUARE - 1) as f32).clamp(0.0, 1.0);
                self.hsv[1] = x;
                self.hsv[2] = 1.0 - y;
            }
            Area::Hue => self.hsv[0] = x,
        }
        self.redraw();
        self.hex = hex(from_hsv(self.hsv));
        self.hex.clone()
    }

    fn redraw(&mut self) {
        self.square = square_image(self.hsv);
        self.strip = strip_image(self.hsv);
    }

    pub fn view(&self) -> Element<'_, Message> {
        let area = |handle: &image::Handle, height: u32, area: Area| {
            mouse_area(
                image(handle.clone())
                    .width(WIDTH as f32)
                    .height(height as f32),
            )
            .on_move(move |point| Message::Picker(Event::Move(area, point)))
            .on_press(Message::Picker(Event::Press(area)))
            .on_release(Message::Picker(Event::Release))
            .on_exit(Message::Picker(Event::Release))
            .interaction(iced::mouse::Interaction::Crosshair)
        };
        let preview =
            container(space().width(32).height(32)).style(style::block(from_hsv(self.hsv), 4.0));
        let input = text_input("#rrggbb", &self.hex)
            .on_input(|typed| Message::Picker(Event::Hex(typed)))
            .padding([7, 10])
            .size(13)
            .width(110)
            .style(style::field);
        let side = column![
            preview,
            input,
            text("Drag, or type a code.")
                .size(12)
                .color(style::colours().faint),
        ]
        .spacing(8);
        row![
            column![
                area(&self.square, SQUARE, Area::Square),
                area(&self.strip, STRIP, Area::Hue),
            ]
            .spacing(8),
            side,
        ]
        .spacing(14)
        .align_y(Center)
        .into()
    }
}

pub fn hex(colour: Color) -> String {
    let [r, g, b, _] = colour.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn from_hsv([h, s, v]: Hsv) -> Color {
    let channel = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    Color::from_rgb(channel(5.0), channel(3.0), channel(1.0))
}

fn to_hsv(c: Color) -> Hsv {
    let max = c.r.max(c.g).max(c.b);
    let range = max - c.r.min(c.g).min(c.b);
    let hue = if range == 0.0 {
        0.0
    } else if max == c.r {
        ((c.g - c.b) / range).rem_euclid(6.0)
    } else if max == c.g {
        (c.b - c.r) / range + 2.0
    } else {
        (c.r - c.g) / range + 4.0
    };
    let saturation = if max == 0.0 { 0.0 } else { range / max };
    [hue / 6.0, saturation, max]
}

/// An image whose pixels are `paint(x, y)`.
fn picture(height: u32, paint: impl Fn(f32, f32) -> Color) -> image::Handle {
    let pixels = (0..height)
        .flat_map(|y| (0..WIDTH).map(move |x| (x, y)))
        .flat_map(|(x, y)| paint(x as f32, y as f32).into_rgba8())
        .collect::<Vec<u8>>();
    image::Handle::from_rgba(WIDTH, height, pixels)
}

/// Every saturation (across) and brightness (down) of the hue, ringed at the choice.
fn square_image([h, s, v]: Hsv) -> image::Handle {
    let (cx, cy) = (s * (WIDTH - 1) as f32, (1.0 - v) * (SQUARE - 1) as f32);
    picture(SQUARE, |x, y| {
        let distance = (x - cx).hypot(y - cy);
        if (4.0..6.0).contains(&distance) {
            Color::WHITE
        } else if (6.0..7.5).contains(&distance) {
            Color::BLACK
        } else {
            from_hsv([h, x / (WIDTH - 1) as f32, 1.0 - y / (SQUARE - 1) as f32])
        }
    })
}

/// Every hue, with a line at the chosen one.
fn strip_image([h, ..]: Hsv) -> image::Handle {
    let at = h * (WIDTH - 1) as f32;
    picture(STRIP, |x, _| {
        let distance = (x - at).abs();
        if distance < 1.5 {
            Color::WHITE
        } else if distance < 3.0 {
            Color::BLACK
        } else {
            from_hsv([x / (WIDTH - 1) as f32, 1.0, 1.0])
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_survive_the_trip_through_hsv() {
        for code in [
            "#000000", "#ffffff", "#e0474c", "#2f9e5f", "#3b82e6", "#d6409f", "#808080",
        ] {
            let colour = theme::hex(code).unwrap();
            assert_eq!(hex(from_hsv(to_hsv(colour))), code);
        }
    }

    /// The view's own mouse handling, driven the way a window drives it.
    #[test]
    fn the_mouse_reaches_the_square_and_the_strip() {
        use iced::mouse::{Button, Event as Mouse};
        let mut picker = Picker::new(Color::BLACK);
        let mut drag = |from: Point| {
            let events = {
                let mut ui = iced_test::Simulator::new(picker.view());
                ui.point_at(from);
                ui.simulate([
                    iced::Event::Mouse(Mouse::CursorMoved { position: from }),
                    iced::Event::Mouse(Mouse::ButtonPressed(Button::Left)),
                    iced::Event::Mouse(Mouse::ButtonReleased(Button::Left)),
                ]);
                ui.into_messages().collect::<Vec<_>>()
            };
            let mut last = (None, false);
            for message in events {
                if let Message::Picker(event) = message {
                    let (colour, settled) = picker.update(event);
                    last = (colour.or(last.0), settled || last.1);
                }
            }
            last
        };
        // Near the square's top right is a strong red, then on the strip, a green.
        let (colour, settled) = drag(Point::new(238.0, 1.0));
        let colour = theme::hex(&colour.expect("the square")).unwrap();
        assert!(colour.r > 0.9 && colour.g < 0.1 && settled, "{colour:?}");
        let (colour, settled) = drag(Point::new(80.0, SQUARE as f32 + 8.0 + 6.0));
        let colour = theme::hex(&colour.expect("the strip")).unwrap();
        assert!(colour.g > 0.9 && colour.r < 0.1 && settled, "{colour:?}");
    }

    #[test]
    fn dragging_picks_and_settles_on_release() {
        let mut picker = Picker::new(theme::hex("#000000").unwrap());
        // Moving over it without pressing picks nothing.
        let top_right = Point::new((WIDTH - 1) as f32, 0.0);
        assert_eq!(
            picker.update(Event::Move(Area::Square, top_right)),
            (None, false)
        );
        let red = Some("#ff0000".to_string());
        assert_eq!(picker.update(Event::Press(Area::Square)), (red, false));
        assert_eq!(picker.update(Event::Release), (None, true));
        // A third along the hue strip is green.
        let third = Point::new((WIDTH - 1) as f32 / 3.0, 4.0);
        picker.update(Event::Move(Area::Hue, third));
        assert_eq!(
            picker.update(Event::Press(Area::Hue)).0.as_deref(),
            Some("#00ff00")
        );
        // Half a code changes nothing; a whole one does, with or without the #.
        assert_eq!(picker.update(Event::Hex("#12".into())), (None, false));
        let typed = picker.update(Event::Hex("3B82E6".into()));
        assert_eq!(typed, (Some("#3b82e6".to_string()), true));
        assert_eq!(picker.hex, "3B82E6", "the box keeps what was typed");
    }
}
