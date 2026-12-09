//! Per-span hover tooltips for rich text.
//!
//! iced's `rich_text` can hit-test spans but only reports clicks on links, and iced's
//! `tooltip` covers a whole widget. `SpanTips` wraps a `rich_text`, lays out an identical
//! paragraph of its own to find the span under the pointer, and shows that span's tooltip
//! beside the cursor. Adapted from iced 0.14's `Tooltip`.

use iced::advanced::layout::{self, Layout};
use iced::advanced::text::{self, Paragraph as _};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use iced::widget::text::{LineHeight, Shaping, Wrapping};
use iced::{
    Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, Vector,
    alignment,
};

type Paragraph = <Renderer as text::Renderer>::Paragraph;
type TextSpan<'a, Link> = text::Span<'a, Link, Font>;

/// Gap between the cursor and the tooltip.
const GAP: f32 = 12.0;

pub struct SpanTips<'a, Link, Message> {
    content: Element<'a, Message>,
    /// The same spans the `rich_text` draws, for hit-testing.
    spans: Vec<TextSpan<'a, Link>>,
    size: f32,
    wrapping: Wrapping,
    /// Span index -> index into `tips`.
    owner: Vec<Option<usize>>,
    tips: Vec<Element<'a, Message>>,
}

impl<'a, Link, Message> SpanTips<'a, Link, Message> {
    /// `owner[i]` names which of `tips` belongs to `spans[i]`, if any. `content` must be a
    /// `rich_text` of exactly `spans` at `size` with `wrapping` and the default font.
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        spans: Vec<TextSpan<'a, Link>>,
        size: f32,
        wrapping: Wrapping,
        owner: Vec<Option<usize>>,
        tips: Vec<Element<'a, Message>>,
    ) -> Self {
        Self {
            content: content.into(),
            spans,
            size,
            wrapping,
            owner,
            tips,
        }
    }
}

#[derive(Default)]
struct State {
    paragraph: Paragraph,
    /// The spans `paragraph` was built from, to skip reshaping on every layout.
    shaped: Vec<TextSpan<'static, ()>>,
    open: Option<Open>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Open {
    tip: usize,
    cursor: Point,
}

impl<Link, Message> Widget<Message, Theme, Renderer> for SpanTips<'_, Link, Message>
where
    Link: Clone,
{
    fn children(&self) -> Vec<Tree> {
        std::iter::once(Tree::new(&self.content))
            .chain(self.tips.iter().map(Tree::new))
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let children: Vec<&dyn Widget<Message, Theme, Renderer>> = std::iter::once(&self.content)
            .chain(self.tips.iter())
            .map(|e| e.as_widget())
            .collect();
        tree.diff_children(&children);
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State::default())
    }

    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let node = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);

        // Mirror rich_text's own layout so span indices line up with what is drawn.
        let state = tree.state.downcast_mut::<State>();
        let bounds = limits.max();
        let size = Pixels(self.size);
        let font = text::Renderer::default_font(renderer);
        let unlinked: Vec<TextSpan<'static, ()>> =
            self.spans.iter().map(|s| without_link(s.clone())).collect();
        if state.shaped != unlinked {
            state.paragraph = Paragraph::with_spans(text::Text {
                content: unlinked.as_slice(),
                bounds,
                size,
                line_height: LineHeight::default(),
                font,
                align_x: text::Alignment::Default,
                align_y: alignment::Vertical::Top,
                shaping: Shaping::Advanced,
                wrapping: self.wrapping,
            });
            state.shaped = unlinked;
        } else {
            match state.paragraph.compare(text::Text {
                content: (),
                bounds,
                size,
                line_height: LineHeight::default(),
                font,
                align_x: text::Alignment::Default,
                align_y: alignment::Vertical::Top,
                shaping: Shaping::Advanced,
                wrapping: self.wrapping,
            }) {
                text::Difference::None => {}
                text::Difference::Bounds => state.paragraph.resize(bounds),
                text::Difference::Shape => {
                    state.paragraph = Paragraph::with_spans(text::Text {
                        content: state.shaped.as_slice(),
                        bounds,
                        size,
                        line_height: LineHeight::default(),
                        font,
                        align_x: text::Alignment::Default,
                        align_y: alignment::Vertical::Top,
                        shaping: Shaping::Advanced,
                        wrapping: self.wrapping,
                    });
                }
            }
        }
        node
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Mouse(_) = event {
            let state = tree.state.downcast_mut::<State>();
            let bounds = layout.bounds();
            let open = cursor.position_over(bounds).and_then(|at| {
                let tip = state
                    .paragraph
                    .hit_span(at - Vector::new(bounds.x, bounds.y))
                    .and_then(|span| self.owner.get(span).copied().flatten())?;
                Some(Open { tip, cursor: at })
            });
            match (state.open, open) {
                (None, None) => {}
                (Some(a), Some(b)) if a.tip == b.tip => {
                    state.open = open;
                    shell.request_redraw();
                }
                _ => {
                    state.open = open;
                    shell.invalidate_layout();
                    shell.request_redraw();
                }
            }
        }

        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let open = tree.state.downcast_ref::<State>().open;
        let (first, rest) = tree.children.split_at_mut(1);

        let content = self.content.as_widget_mut().overlay(
            &mut first[0],
            layout,
            renderer,
            viewport,
            translation,
        );

        let tip = open.and_then(|open| {
            let element = self.tips.get_mut(open.tip)?;
            let tree = rest.get_mut(open.tip)?;
            Some(overlay::Element::new(Box::new(Tip {
                element,
                tree,
                cursor: open.cursor + translation,
            })))
        });

        if content.is_none() && tip.is_none() {
            return None;
        }
        Some(overlay::Group::with_children(content.into_iter().chain(tip).collect()).overlay())
    }
}

fn without_link<Link>(span: TextSpan<'_, Link>) -> TextSpan<'static, ()> {
    TextSpan {
        text: std::borrow::Cow::Owned(span.text.into_owned()),
        size: span.size,
        line_height: span.line_height,
        font: span.font,
        color: span.color,
        link: None,
        highlight: span.highlight,
        padding: span.padding,
        underline: span.underline,
        strikethrough: span.strikethrough,
    }
}

impl<'a, Link, Message> From<SpanTips<'a, Link, Message>> for Element<'a, Message>
where
    Link: Clone + 'a,
    Message: 'a,
{
    fn from(tips: SpanTips<'a, Link, Message>) -> Self {
        Element::new(tips)
    }
}

struct Tip<'a, 'b, Message> {
    element: &'b mut Element<'a, Message>,
    tree: &'b mut Tree,
    cursor: Point,
}

impl<Message> overlay::Overlay<Message, Theme, Renderer> for Tip<'_, '_, Message> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let node = self.element.as_widget_mut().layout(
            self.tree,
            renderer,
            &layout::Limits::new(Size::ZERO, bounds),
        );
        let size = node.size();
        // Above and right of the cursor, kept inside the window.
        let mut x = self.cursor.x + GAP;
        let mut y = self.cursor.y - size.height - GAP;
        if x + size.width > bounds.width {
            x = (self.cursor.x - GAP - size.width).max(0.0);
        }
        if y < 0.0 {
            y = (self.cursor.y + GAP * 1.5).min((bounds.height - size.height).max(0.0));
        }
        node.move_to(Point::new(x, y))
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.element.as_widget().draw(
            self.tree,
            renderer,
            theme,
            style,
            layout,
            cursor,
            &Rectangle::with_size(Size::INFINITE),
        );
    }
}
