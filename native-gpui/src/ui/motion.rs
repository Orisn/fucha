//! Paint-only feedback. Kit owns pointer/keyboard dispatch, disabled state, hit boxes and focus.
//! Idle controls, virtual rows and unchanged targets request no animation frames.
use super::*;
use gpui::{
    AnyElement, ClickEvent, ElementId, Global, Hsla, Interactivity, SharedString, StyleRefinement,
    WindowId,
};
use gpui_base::{Easing, Presence, ReduceMotionPreference, Spring, Timing, Transition, transition};

pub(super) const TOUCH: Duration = Duration::from_millis(120);
pub(super) const SURFACE: Duration = Duration::from_millis(165);
pub(super) const PANEL: Duration = Duration::from_millis(185);
pub(super) const EXIT: Duration = Duration::from_millis(140);

pub(super) fn configure(cx: &mut App) {
    let m = &mut Theme::global_mut(cx).motion;
    m.duration_fast = TOUCH;
    m.duration_normal = SURFACE;
    m.duration_slow = PANEL;
    m.distance_short = gpui::rems(0.1875);
    m.spring_control = Spring::new(SURFACE).with_damping(1.);
    m.spring_move = Spring::new(PANEL).with_damping(1.).with_epsilon(0.1);
}

/// "Off" returns ownership to the OS; it never forces movement over an OS preference.
pub(super) fn preference(explicit: bool, cx: &mut App) {
    let should_reduce = explicit || chrome::high_contrast();
    let previous = cx.try_global::<BeforeOverride>().and_then(|s| s.0);
    if should_reduce {
        let current = cx.reduce_motion();
        if previous.is_none() {
            cx.set_global(BeforeOverride(Some(current)));
        }
        gpui_base::set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
    } else {
        // If the OS has no portal/reading, restore the value that preceded our override.
        // Base replaces this with its most recent system reading when one exists.
        if let Some(value) = previous {
            cx.set_reduce_motion(value);
            cx.set_global(BeforeOverride(None));
        }
        gpui_base::set_reduce_motion_preference(ReduceMotionPreference::System, cx);
    }
}

#[derive(Default)]
struct BeforeOverride(Option<bool>);
impl Global for BeforeOverride {}

#[derive(Default)]
struct Contact {
    release: Option<(WindowId, ElementId, Instant)>,
}
impl Global for Contact {}

fn release_alpha(elapsed: Duration) -> Option<f32> {
    let s = Timing::new(TOUCH).ease(Easing::EaseOut).sample(elapsed);
    (!s.finished).then_some(0.91 + 0.09 * s.directed_progress)
}

fn contact_key(w: &Window, id: &ElementId) -> (WindowId, ElementId) {
    (w.window_handle().window_id(), id.clone())
}

/// Decorate the actual Kit button, not a click-catching wrapper.
#[derive(IntoElement)]
pub(super) struct Button {
    id: ElementId,
    kit: KitButton,
    disabled: bool,
    selection: Option<(bool, Hsla, Hsla)>,
    menu_open: Option<bool>,
}
impl Button {
    pub(super) fn new(id: impl Into<ElementId>) -> Self {
        let id = id.into();
        Self {
            kit: KitButton::new(id.clone()),
            id,
            disabled: false,
            selection: None,
            menu_open: None,
        }
    }
    pub(super) fn label(mut self, s: impl Into<SharedString>) -> Self {
        self.kit = self.kit.label(s);
        self
    }
    pub(super) fn tooltip(mut self, s: impl Into<SharedString>) -> Self {
        self.kit = self.kit.tooltip(s);
        self
    }
    pub(super) fn accessibility_label(mut self, s: impl Into<SharedString>) -> Self {
        self.kit = self.kit.accessibility_label(s);
        self
    }
    pub(super) fn icon(mut self, icon: IconName) -> Self {
        self.kit = self.kit.icon(icon);
        self
    }
    pub(super) fn small(mut self) -> Self {
        self.kit = self.kit.small();
        self
    }
    pub(super) fn xsmall(mut self) -> Self {
        self.kit = self.kit.xsmall();
        self
    }
    pub(super) fn primary(mut self) -> Self {
        self.kit = self.kit.primary();
        self
    }
    pub(super) fn ghost(mut self) -> Self {
        self.kit = self.kit.ghost();
        self
    }
    pub(super) fn secondary(mut self) -> Self {
        self.kit = self.kit.secondary();
        self
    }
    pub(super) fn danger(mut self) -> Self {
        self.kit = self.kit.danger();
        self
    }
    pub(super) fn custom(mut self, v: ButtonCustomVariant) -> Self {
        self.kit = self.kit.custom(v);
        self
    }
    pub(super) fn selected(mut self, on: bool) -> Self {
        self.kit = self.kit.selected(on);
        self
    }
    pub(super) fn aria_selected(mut self, on: bool) -> Self {
        self.kit = self.kit.aria_selected(on);
        self
    }
    pub(super) fn disabled(mut self, on: bool) -> Self {
        self.disabled = on;
        self.kit = self.kit.disabled(on);
        self
    }
    pub(super) fn dropdown_caret(mut self, on: bool) -> Self {
        self.kit = self.kit.dropdown_caret(on);
        self
    }
    pub(super) fn active(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        self.kit = self.kit.active(f);
        self
    }
    pub(super) fn selection(mut self, on: bool, wash: Hsla, ink: Hsla) -> Self {
        self.selection = Some((on, wash, ink));
        self
    }
    pub(super) fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let id = self.id.clone();
        self.kit = self.kit.on_click(move |e, w, cx| {
            if !cx.reduce_motion() {
                let (wid, id) = contact_key(w, &id);
                let now = cx.background_executor().now();
                cx.default_global::<Contact>().release = Some((wid, id, now));
                w.refresh();
            }
            handler(e, w, cx);
        });
        self
    }
}
impl Selectable for Button {
    fn selected(mut self, on: bool) -> Self {
        self.kit = self.kit.selected(on);
        self
    }
    fn is_selected(&self) -> bool {
        self.kit.is_selected()
    }
    fn open(mut self, on: bool) -> Self {
        self.menu_open = Some(on);
        self.kit = self.kit.open(on);
        self
    }
    fn is_open(&self) -> bool {
        self.kit.is_open()
    }
}
impl gpui_component::menu::DropdownMenu for Button {}
impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.kit.style()
    }
}
impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.kit.interactivity()
    }
}
impl ParentElement for Button {
    fn extend(&mut self, children: impl IntoIterator<Item = AnyElement>) {
        self.kit.extend(children)
    }
}

impl RenderOnce for Button {
    fn render(mut self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = contact_key(w, &self.id);
        let now = cx.background_executor().now();
        let press = (!self.disabled && !cx.reduce_motion())
            .then(|| cx.try_global::<Contact>()?.release.as_ref())
            .flatten()
            .filter(|(wid, id, _)| *wid == key.0 && id == &key.1)
            .and_then(|(_, _, start)| release_alpha(now.saturating_duration_since(*start)));
        let touch = Transition::new(TOUCH).easing(Easing::EaseOut);
        if let Some(open) = self.menu_open {
            let held = transition(
                (self.id.clone(), "menu-held"),
                if open { 1.0f32 } else { 0. },
                touch.clone(),
                w,
                cx,
            );
            if held > 0.001 {
                self.kit = self.kit.bg(cx.theme().muted.opacity(held));
            }
        }
        if let Some((active, wash, ink)) = self.selection {
            let t = transition(
                (self.id.clone(), "selected-surface"),
                if active { 1.0f32 } else { 0. },
                touch,
                w,
                cx,
            );
            self.kit = self.kit.bg(cx.theme().sidebar.blend(wash.opacity(t)));
            if t > 0.001 {
                self.kit = self.kit.relative().child(
                    div()
                        .absolute()
                        .left(gpui::px(2.))
                        .top(gpui::px(10. - 2. * t))
                        .bottom(gpui::px(10. - 2. * t))
                        .w(gpui::px(2.))
                        .rounded_full()
                        .bg(ink.opacity(t)),
                );
            }
            if active {
                self.kit = self.kit.text_color(ink);
            }
        }
        if press.is_some() {
            w.request_animation_frame();
        }
        // Kit and its tooltip already own hover. A second on_hover conflicts in 1.0.
        // Keep Kit's pointer affordance; interpolate only the explicitly activated control.
        if let Some(alpha) = press {
            self.kit = self.kit.opacity(alpha);
        }
        self.kit
    }
}

/// Keep the real input entity and Tab order. Only its 1 px edge changes;
/// typing and cursor movement leave the same focus target in place.
#[derive(IntoElement)]
pub(super) struct Field {
    input: Input,
    id: gpui::EntityId,
    focused: bool,
    disabled: bool,
}
impl Field {
    pub(super) fn new(
        field: &Entity<InputState>,
        label: &'static str,
        disabled: bool,
        focused: bool,
    ) -> Self {
        Self {
            input: Input::new(field)
                .aria_label(label)
                .cleanable(true)
                .disabled(disabled)
                .focus_bordered(false),
            id: field.entity_id(),
            focused,
            disabled,
        }
    }
    pub(super) fn prefix(mut self, el: impl IntoElement) -> Self {
        self.input = self.input.prefix(el);
        self
    }
}
impl RenderOnce for Field {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let ink: Hsla = if cx.theme().is_dark() {
            rgb(0x86b9ef)
        } else {
            rgb(0x285b95)
        }
        .into();
        let t = transition(
            (ElementId::from(("input-field", self.id)), "focus-edge"),
            if self.focused { 1.0f32 } else { 0. },
            Transition::new(TOUCH).easing(Easing::EaseOut),
            w,
            cx,
        );
        // Focus gets an immediate unmistakable edge. A departing edge never impersonates focus.
        let weight = if self.focused {
            0.78 + 0.22 * t
        } else {
            0.25 * t
        };
        let border = cx.theme().border.blend(ink.opacity(weight));
        self.input
            .when(!self.disabled && weight > 0., |el| el.border_color(border))
    }
}

/// First paint stays readable; the ID is the surface, never search text, queue size or progress.
#[derive(IntoElement)]
pub(super) struct Reveal {
    id: ElementId,
    content: Div,
}
pub(super) fn reveal(id: impl Into<ElementId>, content: Div) -> Reveal {
    Reveal {
        id: id.into(),
        content,
    }
}
impl RenderOnce for Reveal {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Presence::new((self.id, "surface-appear"), true)
            .transition(Transition::new(SURFACE).easing(Easing::EaseOut))
            .sample(w, cx)
            .progress;
        self.content.opacity(0.90 + 0.10 * t)
    }
}

/// Only interpolate the paint of measured, active progress. Never show unconfirmed bytes.
pub(super) fn paint_fraction(actual: Option<f32>, sample: f32) -> f32 {
    let measured = actual.filter(|v| v.is_finite()).unwrap_or(0.).clamp(0., 1.);
    if sample.is_finite() {
        sample.clamp(0., measured)
    } else {
        measured
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_is_finite_monotone_and_idle_after_budget() {
        let samples = (0..120)
            .map(|ms| release_alpha(Duration::from_millis(ms)).unwrap())
            .collect::<Vec<_>>();
        assert!((samples[0] - 0.91).abs() < 0.001);
        assert!(samples.windows(2).all(|p| p[0] <= p[1] && p[1] <= 1.));
        assert!(release_alpha(TOUCH).is_none());
    }
    #[test]
    fn interpolation_cannot_invent_transfer_or_overshoot_resets() {
        for (actual, sample, want) in [
            (None, 0.5, 0.),
            (Some(0.3), 0.4, 0.3),
            (Some(0.3), 0.2, 0.2),
            (Some(0.), 1., 0.),
            (Some(1.), 1., 1.),
            (Some(0.3), f32::NAN, 0.3),
        ] {
            assert_eq!(paint_fraction(actual, sample), want);
        }
    }
}
