use std::time::Duration;

use anyhow::Result;
use gpui::{App, Bounds, Context, MouseMoveEvent, Pixels, Point, Task, Window};
use ropey::Rope;

use crate::input::{EditorMode, InputBaseState, RopeExt};

/// Hover provider
///
/// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_hover
pub trait HoverProvider {
    /// textDocument/hover
    ///
    /// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_hover
    fn hover(
        &self,
        _text: &Rope,
        _offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>>;
}

/// HERDR: Android Studio's default tooltip delay (`EditorSettingsExternalizable.TOOLTIPS_DELAY_RANGE`).
const HOVER_DELAY: Duration = Duration::from_millis(500);

/// HERDR: IntelliJ's `MouseMovementTracker`. The pointer moves in whole pixels, so a diagonal
/// path has purely horizontal or vertical steps; the direction comes from the last point at
/// least two pixels away, not just the previous one.
#[derive(Default)]
pub(crate) struct HoverMoves {
    history: [Option<Point<Pixels>>; 4],
    current: usize,
}

impl HoverMoves {
    const MARGIN: f32 = 2.;

    fn is_moving_towards(&mut self, location: Point<Pixels>, bounds: Option<Bounds<Pixels>>) -> bool {
        let len = self.history.len();
        let far = |p: Point<Pixels>| (p - location).magnitude() >= Self::MARGIN as f64;
        let previous = (0..len)
            .filter_map(|i| self.history[(self.current + len - i) % len])
            .find(|&p| far(p));
        if self.history[self.current].is_none_or(far) {
            self.current = (self.current + 1) % len;
            self.history[self.current] = Some(location);
        }
        bounds.is_some_and(|bounds| movement_towards(previous, location, bounds))
    }
}

/// IntelliJ's `ScreenUtil.isMovementTowards`.
fn movement_towards(previous: Option<Point<Pixels>>, location: Point<Pixels>, bounds: Bounds<Pixels>) -> bool {
    let Some(previous) = previous.filter(|&p| p != location) else {
        return true;
    };
    if bounds.contains(&location) {
        return true;
    }
    let (left, top) = (f32::from(bounds.left()), f32::from(bounds.top()));
    let (right, bottom) = (f32::from(bounds.right()), f32::from(bounds.bottom()));
    let (px_, py) = (f32::from(previous.x), f32::from(previous.y));
    let (x, y) = (f32::from(location.x), f32::from(location.y));
    let (dx, dy) = (px_ - x, py - y);
    if (dx > 0. && left >= px_) || (dx < 0. && right <= px_) || (dy < 0. && bottom <= py) || (dy > 0. && top >= py) {
        return false;
    }
    if dx == 0. {
        return x >= left && x < right && ((dy > 0.) ^ (top > y));
    }
    if dy == 0. {
        return y >= top && y < bottom && ((dx > 0.) ^ (left > x));
    }
    let a = dy / dx;
    let b = y - a * x;
    let within_y = |cy: f32| cy >= top && cy < bottom;
    let within_x = |cx: f32| cx >= left && cx < right;
    within_y(a * left + b) || within_y(a * right + b) || within_x((top - b) / a) || within_x((bottom - b) / a)
}

impl InputBaseState<EditorMode> {
    /// HERDR: Android Studio's hover: only over a glyph, shown once the pointer has rested
    /// [`HOVER_DELAY`] on it; another symbol closes the card and starts the wait again.
    fn handle_hover_popover(
        &mut self,
        target: Option<usize>,
        window: &mut Window,
        cx: &mut Context<InputBaseState<EditorMode>>,
    ) {
        self.extras.lsp._hover_task = Task::ready(Ok(()));
        let target = target.filter(|_| !self.selecting);
        if let (Some(offset), Some(popover)) = (target, self.extras.hover_popover.as_ref()) {
            if popover.symbol_range.contains(&offset) {
                return;
            }
        }
        if self.extras.hover_popover.take().is_some() {
            cx.notify();
        }
        let (Some(offset), Some(provider)) = (target, self.extras.lsp.hover_provider.clone()) else {
            return;
        };

        let text = self.text.clone();
        let mut symbol_range = self.text.word_range(offset).unwrap_or(offset..offset + 1);
        let editor = cx.entity();
        // Every mouse move replaces this task, so the provider is asked only once the pointer rests.
        self.extras.lsp._hover_task = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOVER_DELAY).await;

            let task = this.update_in(cx, |_, window, cx| {
                provider.hover(&text, offset, window, cx)
            })?;
            let result = task.await?;

            _ = editor.update(cx, |editor, cx| {
                if let Some(hover) = result {
                    if let Some(range) = hover.range {
                        let start = editor.text.position_to_offset(&range.start);
                        let end = editor.text.position_to_offset(&range.end);
                        symbol_range = start..end;
                    }
                    editor.present_hover(symbol_range, hover, cx);
                }
            });

            Ok(())
        });
    }

    pub(crate) fn handle_mouse_move(
        &mut self,
        offset: usize,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.alt {
            self.clear_hover_state(cx);
            return;
        }
        if event.modifiers.secondary(cx) {
            self.handle_hover_definition(offset, window, cx);
        } else {
            // Repaint only when the definition underline goes away; the hover
            // and definition results notify when they arrive.
            if !self.extras.hover_definition.is_empty() {
                self.extras.hover_definition.clear();
                cx.notify();
            }
            let card = self.extras.hover_popover.as_ref().and_then(|popover| popover.card);
            if self.extras.hover_moves.is_moving_towards(event.position, card) {
                return;
            }
            let target = (!event.modifiers.modified())
                .then(|| self.offset_over_text(event.position))
                .flatten();
            self.handle_hover_popover(target, window, cx);
        }
    }

    pub fn clear_hover_state(&mut self, cx: &mut Context<Self>) {
        let changed =
            !self.extras.hover_definition.is_empty() || self.extras.hover_popover.is_some();
        self.extras.hover_definition.clear();
        self.extras.hover_popover = None;
        self.extras.lsp._hover_task = Task::ready(Ok(()));
        if changed {
            cx.notify();
        }
    }
}
