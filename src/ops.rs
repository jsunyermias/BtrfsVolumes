//! Indicator of operations in progress (like Nautilus's when copying or extracting):
//! a pill in the bottom-left corner with a progress circle and
//! a title. Clicking it expands the details of each operation.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

const CSS: &str = "
/* Section headers in menus without bold, as in Checkpoints */
popover.menu label.title.separator {
    font-weight: normal;
}
/* The volume already shown: no hover or press feedback (see mark_current) */
.navigation-sidebar > row.current:selected:hover,
.navigation-sidebar > row.current:selected:active {
    background-color: alpha(currentColor, .1);
}
.op-indicator > button {
    border-radius: 12px;
    padding: 8px 12px;
    background-color: @popover_bg_color;
    color: @popover_fg_color;
    box-shadow: 0 1px 3px rgba(0,0,0,.25), 0 0 0 1px rgba(0,0,0,.06);
}
.op-indicator > button:hover { background-image: image(alpha(currentColor, .06)); }
.op-row { padding: 6px 0; }
";

#[derive(Clone, PartialEq)]
enum State {
    /// `None` = it is not yet known how much is left
    Running(Option<f64>),
    Done,
    Warning,
    Failed,
}

struct Op {
    title: String,
    state: RefCell<State>,
    counter: RefCell<String>,
    row: gtk::Box,
    bar: gtk::ProgressBar,
    detail: gtk::Label,
    warnings: gtk::Label,
    expander: gtk::Expander,
    close: gtk::Button,
}

pub struct Ops {
    root: gtk::MenuButton,
    circle: gtk::DrawingArea,
    icon: gtk::Image,
    title: gtk::Label,
    list: gtk::Box,
    ops: RefCell<Vec<Rc<Op>>>,
    phase: Cell<f64>,
    ticking: Cell<bool>,
    hide_timer: RefCell<Option<glib::SourceId>>,
}

/// Lets whoever starts the operation report its progress.
pub struct Handle {
    ops: Rc<Ops>,
    op: Rc<Op>,
}

impl Ops {
    pub fn new() -> Rc<Self> {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(CSS);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }

        let circle = gtk::DrawingArea::builder()
            .content_width(20)
            .content_height(20)
            .valign(gtk::Align::Center)
            .build();
        let icon = gtk::Image::builder().pixel_size(16).visible(false).build();
        let title = gtk::Label::builder()
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let content = gtk::Box::builder().spacing(10).build();
        content.append(&circle);
        content.append(&icon);
        content.append(&title);

        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .width_request(340)
            .build();
        let popover = gtk::Popover::builder()
            .child(
                &gtk::ScrolledWindow::builder()
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(420)
                    .child(&list)
                    .build(),
            )
            .position(gtk::PositionType::Top)
            .build();

        let root = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            // Takes the width of the sidebar without overflowing it (the details may)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::End)
            .margin_start(8)
            .margin_end(8)
            .margin_bottom(8)
            .visible(false)
            .css_classes(["op-indicator"])
            .build();

        let ops = Rc::new(Ops {
            root,
            circle,
            icon,
            title,
            list,
            ops: RefCell::default(),
            phase: Cell::new(0.0),
            ticking: Cell::new(false),
            hide_timer: RefCell::default(),
        });

        let weak = Rc::downgrade(&ops);
        ops.circle.set_draw_func(move |area, cr, w, h| {
            let Some(ops) = weak.upgrade() else { return };
            let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
            let r = cx.min(cy) - 1.0;
            let fg = area.color();
            let set = |alpha: f32| {
                cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, (fg.alpha() * alpha) as f64)
            };
            // Ring: faint track and progress arc (or a spinning arc)
            cr.set_line_width(2.5);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            let r = r - 1.25;
            set(0.2);
            cr.arc(cx, cy, r, 0.0, std::f64::consts::TAU);
            let _ = cr.stroke();
            set(1.0);
            let start = -std::f64::consts::FRAC_PI_2;
            let (a0, a1) = match ops.fraction() {
                Some(f) => (start, start + f.clamp(0.0, 1.0) * std::f64::consts::TAU),
                None => {
                    let p = ops.phase.get();
                    (start + p, start + p + std::f64::consts::PI * 0.6)
                }
            };
            if a1 > a0 {
                cr.arc(cx, cy, r, a0, a1);
                let _ = cr.stroke();
            }
        });

        // When the details close, the ones that finished successfully are removed.
        let weak = Rc::downgrade(&ops);
        popover.connect_closed(move |_| {
            if let Some(ops) = weak.upgrade() {
                ops.prune(false);
            }
        });
        ops
    }

    pub fn widget(&self) -> &gtk::MenuButton {
        &self.root
    }

    /// Average fraction of the running operations; `None` if any does not know it yet.
    fn fraction(&self) -> Option<f64> {
        let ops = self.ops.borrow();
        let running: Vec<Option<f64>> = ops
            .iter()
            .filter_map(|o| match *o.state.borrow() {
                State::Running(f) => Some(f),
                _ => None,
            })
            .collect();
        if running.is_empty() {
            return Some(1.0);
        }
        let known: Option<Vec<f64>> = running.into_iter().collect();
        known.map(|v| v.iter().sum::<f64>() / v.len() as f64)
    }

    pub fn start(self: &Rc<Self>, title: &str) -> Handle {
        let bar = gtk::ProgressBar::new();
        let detail = gtk::Label::builder()
            .label(crate::i18n::tr("Waiting for authorization…"))
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .css_classes(["caption", "dim-label"])
            .build();
        let warnings = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["caption", "monospace"])
            .build();
        let expander = gtk::Expander::builder().label(crate::i18n::tr("Warnings")).child(&warnings).visible(false).build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(crate::i18n::tr("Dismiss"))
            .css_classes(["flat", "circular"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let head = gtk::Box::builder().spacing(6).build();
        head.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        head.append(&close);
        let row = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["op-row"])
            .build();
        row.append(&head);
        row.append(&bar);
        row.append(&detail);
        row.append(&expander);

        if self.list.first_child().is_some() {
            self.list.prepend(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        self.list.prepend(&row);

        let op = Rc::new(Op {
            title: title.to_string(),
            state: RefCell::new(State::Running(None)),
            counter: RefCell::default(),
            row,
            bar,
            detail,
            warnings,
            expander,
            close,
        });
        {
            let (weak, op_w) = (Rc::downgrade(self), Rc::downgrade(&op));
            op.close.connect_clicked(move |_| {
                if let (Some(ops), Some(op)) = (weak.upgrade(), op_w.upgrade()) {
                    ops.remove(&op);
                }
            });
        }
        self.ops.borrow_mut().push(op.clone());
        if let Some(id) = self.hide_timer.take() {
            id.remove();
        }
        self.root.set_visible(true);
        self.update();
        self.tick();
        Handle { ops: self.clone(), op }
    }

    /// Keeps the circle spinning for as long as needed.
    fn tick(self: &Rc<Self>) {
        if self.ticking.get() {
            return;
        }
        self.ticking.set(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(40), move || {
            let Some(ops) = weak.upgrade() else { return glib::ControlFlow::Break };
            if ops.fraction().is_some() {
                ops.ticking.set(false);
                ops.circle.queue_draw();
                return glib::ControlFlow::Break;
            }
            ops.phase.set((ops.phase.get() + 0.18) % std::f64::consts::TAU);
            ops.circle.queue_draw();
            glib::ControlFlow::Continue
        });
    }

    fn update(self: &Rc<Self>) {
        let ops = self.ops.borrow();
        let running: Vec<&Rc<Op>> = ops
            .iter()
            .filter(|o| matches!(*o.state.borrow(), State::Running(_)))
            .collect();
        let failed = ops.iter().filter(|o| *o.state.borrow() == State::Failed).count();
        let warned = ops.iter().filter(|o| *o.state.borrow() == State::Warning).count();

        let (text, icon) = match running.len() {
            1 => {
                let c = running[0].counter.borrow();
                let t = if c.is_empty() { running[0].title.clone() } else { format!("{} · {c}", running[0].title) };
                (t, None)
            }
            n if n > 1 => (crate::trf!("{n} operations in progress", n = n), None),
            _ if failed > 0 => (crate::i18n::tr("An operation failed").to_string(), Some("dialog-error-symbolic")),
            _ if warned > 0 => (crate::i18n::tr("Completed with warnings").to_string(), Some("dialog-warning-symbolic")),
            _ => (crate::i18n::tr("Completed").to_string(), Some("emblem-ok-symbolic")),
        };
        self.title.set_text(&text);
        self.circle.set_visible(icon.is_none());
        self.icon.set_visible(icon.is_some());
        if let Some(i) = icon {
            self.icon.set_icon_name(Some(i));
        }
        self.circle.queue_draw();
        let all_ok = running.is_empty() && failed == 0 && warned == 0 && !ops.is_empty();
        drop(ops);

        // If everything finished successfully, the indicator goes away by itself after a while.
        if all_ok && !self.root.is_active() {
            let weak = Rc::downgrade(self);
            let id = glib::timeout_add_local_once(std::time::Duration::from_secs(5), move || {
                if let Some(ops) = weak.upgrade() {
                    ops.hide_timer.take();
                    if !ops.root.is_active() {
                        ops.prune(false);
                    }
                }
            });
            if let Some(old) = self.hide_timer.replace(Some(id)) {
                old.remove();
            }
        }
    }

    fn remove(self: &Rc<Self>, op: &Rc<Op>) {
        if let Some(sep) = op.row.next_sibling().filter(|w| w.is::<gtk::Separator>()) {
            self.list.remove(&sep);
        } else if let Some(sep) = op.row.prev_sibling().filter(|w| w.is::<gtk::Separator>()) {
            self.list.remove(&sep);
        }
        self.list.remove(&op.row);
        self.ops.borrow_mut().retain(|o| !Rc::ptr_eq(o, op));
        if self.ops.borrow().is_empty() {
            self.root.popdown();
            self.root.set_visible(false);
        } else {
            self.update();
        }
    }

    /// Removes the successful ones (and, with `all`, also those with warnings or failures).
    fn prune(self: &Rc<Self>, all: bool) {
        let done: Vec<Rc<Op>> = self
            .ops
            .borrow()
            .iter()
            .filter(|o| {
                let s = o.state.borrow();
                *s == State::Done || (all && !matches!(*s, State::Running(_)))
            })
            .cloned()
            .collect();
        for op in done {
            self.remove(&op);
        }
    }
}

impl Handle {
    /// Progress as a fraction (for operations not counted in items,
    /// like a scrub, which is measured in bytes). `counter` is the short text of the
    /// indicator (e.g. “48 %”).
    pub fn progress_fraction(&self, fraction: Option<f64>, counter: &str, detail: &str) {
        match fraction {
            Some(f) => {
                let f = f.clamp(0.0, 1.0);
                *self.op.state.borrow_mut() = State::Running(Some(f));
                self.op.bar.set_fraction(f);
            }
            None => self.op.bar.pulse(),
        }
        *self.op.counter.borrow_mut() = counter.to_string();
        self.op.detail.set_text(detail);
        self.ops.update();
        self.ops.tick();
    }

    fn finish(&self, state: State, message: &str, warnings: &str) {
        *self.op.state.borrow_mut() = state;
        self.op.bar.set_fraction(1.0);
        self.op.counter.borrow_mut().clear();
        self.op.detail.set_text(message);
        self.op.close.set_visible(true);
        if !warnings.is_empty() {
            self.op.warnings.set_text(warnings);
            self.op.expander.set_label(Some(&crate::trf!("Warnings ({arg0})", arg0 = warnings.lines().count())));
            self.op.expander.set_visible(true);
        }
        self.ops.update();
    }

    pub fn done(&self, message: &str) {
        self.finish(State::Done, message, "");
    }

    pub fn warning(&self, message: &str, warnings: &str) {
        self.finish(State::Warning, message, warnings);
    }

    pub fn failed(&self, message: &str) {
        self.op.bar.add_css_class("error");
        self.finish(State::Failed, message, "");
    }
}
