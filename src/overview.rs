//! Overview of a filesystem: warnings, space, disks and information.
//! Status data comes from `/sys/fs/btrfs` (see `sysfs.rs`).

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::scrub::Status;
use crate::scrub_ui;
use crate::sysfs::{DevErrors, Filesystem, Space, SpaceGroup};

/// Something that needs attention, for the view header and the sidebar icon.
pub struct Problem {
    pub title: String,
    pub detail: String,
}

pub fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

pub fn problems(f: &Filesystem, scrub: Option<&Status>, routine_alert: Option<&(String, String)>) -> Vec<Problem> {
    let mut out = Vec::new();
    if let Some((title, detail)) = routine_alert {
        out.push(Problem { title: title.clone(), detail: detail.clone() });
    }
    if let Some(s) = scrub.filter(|s| s.has_errors()) {
        out.push(Problem { title: crate::i18n::tr("The last scrub found errors").into(), detail: scrub_errors_detail(s) });
    }
    for id in &f.missing {
        out.push(Problem {
            title: crate::trf!("Device no. {id} is missing", id = id),
            detail: crate::i18n::tr("The kernel cannot find it. Depending on the profile, the filesystem may continue operating in degraded mode or may not allow writes.").into(),
        });
    }
    let errors = f.error_total();
    if errors > 0 {
        out.push(Problem {
            title: crate::trnf!("{n} disk error recorded", "{n} disk errors recorded", errors, n = errors),
            detail: crate::i18n::tr("Btrfs counts these since the filesystem was created or the counters were reset. See the error types in the device section below.").into(),
        });
    }
    if f.quota.enabled().is_some_and(|q| q.inconsistent) {
        out.push(Problem {
            title: crate::i18n::tr("Quotas are out of date").into(),
            detail: format!("{}  ›  {}  ›  {}", crate::i18n::tr("Management"), crate::i18n::tr("Quotas"), crate::i18n::tr("Rescan")),
        });
    }
    if f.low_unallocated() {
        out.push(Problem {
            title: crate::trf!("Unallocated space is low ({arg0})", arg0 = size(f.unallocated().unwrap_or(0))),
            detail: crate::trf!("If Btrfs needs a new metadata chunk ({arg0} on disk) and there is no room, it will report “no space” even if there is space in data chunks. A balance (under “Maintenance”) can compact underused chunks and free space.", arg0 = size(f.metadata_chunk_need())),
        });
    }
    out
}

/// Details of the scrub errors warning. It only says they were corrected if
/// btrfs confirms it: some corrected and “Uncorrectable: 0”. If it does not say so (or
/// it was a check-only scrub, which corrects nothing), it is not claimed.
fn scrub_errors_detail(s: &Status) -> String {
    let summary = scrub_ui::errors_summary(s);
    match (s.corrected, s.uncorrectable) {
        (_, Some(u)) if u > 0 => crate::trf!("{summary}. Uncorrectable errors indicate damaged data without a good copy: recover those files from a backup.", summary = summary),
        (Some(c), Some(0)) if c > 0 => {
            crate::trf!("{summary}. Btrfs corrected them using another copy; if they recur, the device may be failing.", summary = summary)
        }
        _ => crate::trf!("{summary}. Btrfs does not indicate that they were corrected. Check scrub status under “Maintenance”; if they recur, the device may be failing.", summary = summary),
    }
}

/// Text of `exclusive_operation`.
pub fn exclusive_op_label(op: &str) -> &str {
    match op {
        "balance" => crate::i18n::tr("Balance running"),
        "balance paused" => crate::i18n::tr("Balance paused"),
        "device add" => crate::i18n::tr("Adding a device"),
        "device remove" => crate::i18n::tr("Removing a device"),
        "device replace" => crate::i18n::tr("Replacing a device"),
        "resize" => crate::i18n::tr("Resizing"),
        "swap activate" => crate::i18n::tr("Activating a swap file"),
        other => other,
    }
}

fn profile_label(p: &str) -> String {
    match p {
        "single" => "single".into(),
        "dup" => "DUP".into(),
        other => other.to_uppercase(),
    }
}

// ── Space bar colors ───────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Swatch {
    Data,
    DataFree,
    Meta,
    MetaFree,
    System,
    Unallocated,
}

impl Swatch {
    /// Same shades in light and dark (blue and purple from the GNOME palette);
    /// unallocated uses the text color, very faint.
    fn rgba(self, fg: &gdk::RGBA) -> gdk::RGBA {
        let (r, g, b) = match self {
            Swatch::Data | Swatch::DataFree => (0.208, 0.518, 0.894),
            Swatch::Meta | Swatch::MetaFree => (0.569, 0.255, 0.675),
            Swatch::System => (0.902, 0.380, 0.0),
            Swatch::Unallocated => (fg.red() as f64, fg.green() as f64, fg.blue() as f64),
        };
        let a = match self {
            Swatch::Data | Swatch::Meta | Swatch::System => 1.0,
            Swatch::DataFree | Swatch::MetaFree => 0.35,
            Swatch::Unallocated => 0.12,
        };
        gdk::RGBA::new(r as f32, g as f32, b as f32, a)
    }
}

fn rounded(cr: &gtk::cairo::Context, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(w - r, r, r, -PI / 2.0, 0.0);
    cr.arc(w - r, h - r, r, 0.0, PI / 2.0);
    cr.arc(r, h - r, r, PI / 2.0, PI);
    cr.arc(r, r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

/// Bar with the distribution of the disks: data, metadata, system and unallocated.
fn space_bar(segments: Vec<(Swatch, u64)>) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_height(18)
        .hexpand(true)
        .margin_top(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    area.set_draw_func(move |a, cr, w, h| {
        let (w, h) = (w as f64, h as f64);
        let total: u64 = segments.iter().map(|s| s.1).sum();
        if total == 0 {
            return;
        }
        let fg = a.color();
        rounded(cr, w, h, h / 2.0);
        cr.clip();
        let mut x = 0.0;
        for (sw, v) in &segments {
            let width = w * (*v as f64) / (total as f64);
            let c = sw.rgba(&fg);
            cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
            cr.rectangle(x, 0.0, width + 0.5, h);
            let _ = cr.fill();
            x += width;
        }
    });
    area
}

fn swatch(sw: Swatch) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(12)
        .content_height(12)
        .valign(gtk::Align::Center)
        .build();
    area.set_draw_func(move |a, cr, w, h| {
        let c = sw.rgba(&a.color());
        rounded(cr, w as f64, h as f64, 3.0);
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha().max(0.25) as f64);
        let _ = cr.fill();
    });
    area
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .build()
}

fn info_row(title: &str, value: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .use_markup(false)
        .subtitle_selectable(true)
        .css_classes(["property"])
        .build()
}

/// “3 GB used of 4 GB allocated · DUP · takes 8 GB on the disks”. What
/// could not be read is reported as unknown; it is never shown as 0.
pub fn space_text(s: &Space) -> String {
    let profiles: Vec<String> = s.profiles.iter().map(|p| profile_label(p)).collect();
    let mut sub = match (s.used, s.total) {
        (Some(u), Some(t)) => crate::trf!("{arg0} used of {arg1} allocated", arg0 = size(u), arg1 = size(t)),
        (Some(u), None) => crate::trf!("{arg0} used; allocated space is unknown", arg0 = size(u)),
        (None, Some(t)) => crate::trf!("{arg0} allocated; used space is unknown", arg0 = size(t)),
        (None, None) => crate::i18n::tr("Allocated and used space are unknown").to_string(),
    };
    if !profiles.is_empty() {
        sub.push_str(&format!(" · {}", profiles.join(", ")));
    }
    if let Some(d) = s.disk_total.filter(|d| Some(*d) != s.total) {
        sub.push_str(&crate::trf!(" · occupies {arg0} on disk", arg0 = size(d)));
    }
    sub
}

/// Segments of the space bar. `None` if any value is missing: a bar with
/// gaps taken as zero would give a false picture of the distribution.
/// A block type that could not be read also leaves no bar
/// (`unallocated()` is `None`); one that does not exist adds no segments.
fn bar_segments(f: &Filesystem) -> Option<Vec<(Swatch, u64)>> {
    let unallocated = f.unallocated()?;
    let mut segments = Vec::new();
    // Mixed groups hold data and metadata: with the data color
    for (g, used_sw, free_sw) in [
        (&f.data, Swatch::Data, Swatch::DataFree),
        (&f.mixed, Swatch::Data, Swatch::DataFree),
        (&f.metadata, Swatch::Meta, Swatch::MetaFree),
    ] {
        if let Some(s) = g.space() {
            let (used, total) = (s.disk_used?, s.disk_total?);
            segments.push((used_sw, used));
            segments.push((free_sw, total.saturating_sub(used)));
        }
    }
    if let Some(s) = f.system.space() {
        segments.push((Swatch::System, s.disk_total?));
    }
    segments.push((Swatch::Unallocated, unallocated));
    Some(segments)
}

/// Row of a block type: nothing if it does not exist; if it could not be read, it says so.
fn group_row(name: &str, g: &SpaceGroup, sw: Swatch) -> Option<adw::ActionRow> {
    match g {
        SpaceGroup::Absent => None,
        SpaceGroup::Unreadable => {
            let r = row(name, crate::i18n::tr("Could not read"));
            r.add_prefix(&swatch(sw));
            Some(r)
        }
        SpaceGroup::Read(s) => Some(space_row(name, s, sw)),
    }
}

fn space_row(name: &str, s: &Space, sw: Swatch) -> adw::ActionRow {
    let sub = space_text(s);
    let r = row(name, &sub);
    r.add_prefix(&swatch(sw));
    r
}

fn errors_text(e: &DevErrors) -> String {
    if e.total() == 0 {
        return crate::i18n::tr("No errors").into();
    }
    let parts: Vec<String> = [
        (e.write, crate::i18n::tr("write")),
        (e.read, crate::i18n::tr("read")),
        (e.flush, crate::i18n::tr("flush")),
        (e.corruption, crate::i18n::tr("corruption (checksum)")),
        (e.generation, crate::i18n::tr("generation")),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    parts.join(", ")
}

fn group(title: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().title(title).build()
}

/// Removes a group from the previous view to put it in the new one (the scrub
/// and balance groups are kept across updates).
pub(crate) fn take(group: &adw::PreferencesGroup) -> &adw::PreferencesGroup {
    if let Some(parent) = group.parent().and_downcast::<gtk::Box>() {
        parent.remove(group);
    }
    group
}

/// Overview pages: status (information only) and
/// maintenance (what can be done). Only the content: each tab
/// puts it in its own scroller, which is kept (and with it, the scroll position).
pub struct Pages {
    pub info: adw::Clamp,
    pub maintenance: adw::Clamp,
}

pub(crate) fn new_page() -> gtk::Box {
    let page = gtk::Box::new(gtk::Orientation::Vertical, 24);
    page.set_margin_top(24);
    page.set_margin_bottom(24);
    page.set_margin_start(12);
    page.set_margin_end(12);
    page
}

pub(crate) fn clamped(page: &gtk::Box) -> adw::Clamp {
    adw::Clamp::builder().maximum_size(720).child(page).build()
}

fn device_footer(busy: bool) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.set_halign(gtk::Align::Start);
    if busy {
        let spinner = gtk::Spinner::new();
        spinner.start();
        spinner.set_tooltip_text(Some(crate::i18n::tr("Operation in progress")));
        bar.append(&spinner);
    }
    for (icon, label, action) in [
        ("list-add-symbolic", crate::i18n::tr("Add device"), "disk.add"),
        ("media-playlist-repeat-symbolic", crate::i18n::tr("Replace device"), "disk.replace"),
    ] {
        let button = gtk::Button::builder().icon_name(icon).tooltip_text(label)
            .action_name(action).css_classes(["flat"]).build();
        bar.append(&button);
    }
    let menu = gio::Menu::new();
    menu.append(Some(crate::i18n::tr("Device IDs")), Some("disk.devices"));
    menu.append(Some(crate::i18n::tr("Convert data profile")), Some("disk.raid"));
    menu.append(Some(crate::i18n::tr("Reset error counters")), Some("disk.reset"));
    let more = gtk::MenuButton::builder().icon_name("view-more-symbolic")
        .tooltip_text(crate::i18n::tr("Devices")).menu_model(&menu)
        .css_classes(["flat"]).build();
    bar.append(&more);
    bar
}

#[allow(clippy::too_many_arguments)]
pub fn build(
    f: &Filesystem,
    scrub_group: &adw::PreferencesGroup,
    scrub: Option<&Status>,
    balance_group: &adw::PreferencesGroup,
    routines_group: &adw::PreferencesGroup,
    routine_alert: Option<&(String, String)>,
    disk_actions: &gio::SimpleActionGroup,
    busy: bool,
) -> Pages {
    let page = new_page();
    let maint = new_page();

    // ── Warnings ──
    let problems = problems(f, scrub, routine_alert);
    if !problems.is_empty() {
        let g = group(crate::i18n::tr("Needs attention"));
        for p in &problems {
            let r = row(&p.title, &p.detail);
            r.set_subtitle_lines(0);
            let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
            icon.add_css_class("warning");
            r.add_prefix(&icon);
            g.add(&r);
        }
        page.append(&g);
    }
    // Balance has its own group; here, the other exclusive operations
    if let Some(op) = f.exclusive_op.as_ref().filter(|o| !o.starts_with("balance")) {
        let g = group(crate::i18n::tr("Operation in progress"));
        let r = row(exclusive_op_label(op), crate::i18n::tr("The kernel performs this operation; it continues even if you close the window."));
        if !op.contains("paused") {
            r.add_prefix(&gtk::Spinner::builder().spinning(true).build());
        }
        g.add(&r);
        page.append(&g);
    }

    // ── Space ──
    let g = group(crate::i18n::tr("Space"));
    let unalloc = f.unallocated();
    // The bar goes outside the list, right below the group (if everything is known)
    let bar = bar_segments(f).map(|segments| {
        let bar = space_bar(segments);
        bar.update_property(&[gtk::accessible::Property::Label(crate::i18n::tr("Disk space distribution"))]);
        bar
    });
    for (name, group, sw) in [
        (crate::i18n::tr("Data"), &f.data, Swatch::Data),
        (crate::i18n::tr("Data and metadata"), &f.mixed, Swatch::Data),
        (crate::i18n::tr("Metadata"), &f.metadata, Swatch::Meta),
        (crate::i18n::tr("System"), &f.system, Swatch::System),
    ] {
        if let Some(r) = group_row(name, group, sw) {
            g.add(&r);
        }
    }
    let un = row(
        crate::i18n::tr("Unallocated"),
        &match unalloc {
            Some(u) => crate::trf!("{arg0} free for new chunks of any type", arg0 = size(u)),
            None => crate::i18n::tr("Unknown: a device size, chunk type or occupied space is missing").into(),
        },
    );
    un.add_prefix(&swatch(Swatch::Unallocated));
    g.add(&un);
    if let Some(t) = f.device_total() {
        g.add(&row(crate::i18n::tr("Device sizes"), &size(t)));
    }
    let space = gtk::Box::new(gtk::Orientation::Vertical, 0);
    space.append(&g);
    if let Some(bar) = &bar {
        space.append(bar);
    }
    page.append(&space);

    // ── Maintenance: balance ──
    maint.append(take(balance_group));

    // ── Disks ──
    let g = group(crate::i18n::tr("Devices"));
    let devices = gtk::Box::new(gtk::Orientation::Vertical, 8);
    devices.insert_action_group("disk", Some(disk_actions));
    // With a single device, its errors go on its own row; with several,
    // the id of each one cannot be matched to its name by reading /sys
    let single = f.devices.len() == 1 && f.dev_errors.len() <= 1;
    for d in &f.devices {
        let mut sub = d.size.map(size).unwrap_or_else(|| crate::i18n::tr("Unknown size").into());
        if single {
            match f.dev_errors.values().next() {
                Some(e) => sub.push_str(&format!(" · {}", errors_text(e))),
                None => sub.push_str(crate::i18n::tr(" · This kernel requires administrator permissions to report errors")),
            }
        }
        let r = row(&format!("/dev/{}", d.node), &sub);
        let remove = gtk::Button::builder()
            .icon_name("list-remove-symbolic")
            .tooltip_text(format!("{} · /dev/{}", crate::i18n::tr("Remove device"), d.node))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        remove.set_action_target_value(Some(&d.node.to_variant()));
        remove.set_action_name(Some("disk.remove"));
        if single && f.error_total() > 0 {
            let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
            icon.add_css_class("warning");
            r.add_suffix(&icon);
        }
        r.add_suffix(&remove);
        g.add(&r);
    }
    devices.append(&g);
    devices.append(&device_footer(busy));
    page.append(&devices);
    if !single && (!f.dev_errors.is_empty() || !f.missing.is_empty()) {
        let g = group(crate::i18n::tr("Errors per device"));
        g.set_description(Some(crate::i18n::tr("By Btrfs device number, as in “btrfs device stats”.")));
        let mut ids: Vec<u64> = f.dev_errors.keys().copied().chain(f.missing.iter().copied()).collect();
        ids.sort();
        ids.dedup();
        for id in ids {
            let mut sub = f.dev_errors.get(&id).map(errors_text).unwrap_or_else(|| crate::i18n::tr("No data").into());
            if f.missing.contains(&id) {
                sub = crate::trf!("Missing · {sub}", sub = sub);
            }
            let r = row(&crate::trf!("Device no. {id}", id = id), &sub);
            if f.missing.contains(&id) || f.dev_errors.get(&id).is_some_and(|e| e.total() > 0) {
                let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
                icon.add_css_class("warning");
                r.add_suffix(&icon);
            }
            g.add(&r);
        }
        page.append(&g);
    }

    // ── Scrub ── (the same group on every update, so as not to lose its state)
    maint.append(take(scrub_group));

    // ── Routines ──
    maint.append(take(routines_group));

    // ── Information ──
    let g = group(crate::i18n::tr("Information"));
    g.add(&info_row("UUID", &f.uuid));
    g.add(&info_row(crate::i18n::tr("Label"), if f.label.is_empty() { crate::i18n::tr("No label") } else { &f.label }));
    if !f.mounts.is_empty() {
        let r = info_row(crate::i18n::trn("Mount point", "Mount points", f.mounts.len() as u64), &f.mounts.join("\n"));
        r.set_subtitle_lines(0);
        g.add(&r);
    }
    if let Some(c) = &f.checksum {
        g.add(&info_row(crate::i18n::tr("Checksum"), c));
    }
    if let (Some(n), Some(s)) = (f.nodesize, f.sectorsize) {
        g.add(&info_row(crate::i18n::tr("Node and sector size"), &format!("{} · {}", size(n), size(s))));
    }
    if !f.features.is_empty() {
        let r = info_row(crate::i18n::tr("Features"), &f.features.join(", "));
        r.set_subtitle_lines(0);
        g.add(&r);
    }
    page.append(&g);

    Pages { info: clamped(&page), maintenance: clamped(&maint) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(total: Option<u64>, used: Option<u64>, disk_total: Option<u64>, disk_used: Option<u64>) -> Space {
        Space { total, used, disk_total, disk_used, profiles: vec!["single".into()] }
    }

    // Sizes are compared with `size()` (glib::format_size), not with
    // fixed text: their decimal separator and spacing depend on the language.
    #[test]
    fn unknown_space_is_not_zero() {
        let g = 1u64 << 30;
        assert_eq!(
            space_text(&space(Some(4 * g), Some(3 * g), Some(4 * g), Some(3 * g))),
            format!("{} used of {} allocated · single", size(3 * g), size(4 * g))
        );
        assert!(!space_text(&space(None, None, Some(g), None)).contains(&size(0)));
        assert!(space_text(&space(None, Some(g), None, None)).starts_with(&format!("{} used; allocated space is unknown", size(g))));
    }

    #[test]
    fn corrected_only_when_btrfs_says_so() {
        let detail = |extra: &str| scrub_errors_detail(&crate::scrub::parse(&format!("Status: finished\nError summary:    csum=3\n{extra}")));
        assert!(detail("  Corrected:      3\n  Uncorrectable:  0\n").contains("corrected them"));
        // Without confirmation: not claimed
        assert!(!detail("").contains("Btrfs corrected them"));
        assert!(!detail("  Corrected:      3\n").contains("Btrfs corrected them"));
        assert!(!detail("  Uncorrectable:  0\n").contains("Btrfs corrected them"));
        // Check only: nothing corrected
        assert!(!detail("  Corrected:      0\n  Uncorrectable:  0\n").contains("corrected them"));
        assert!(detail("  Corrected:      1\n  Uncorrectable:  2\n").contains("Uncorrectable errors indicate damaged data"));
    }

    #[test]
    fn bar_needs_every_value() {
        let mut f = crate::sysfs::tests::sample();
        assert!(bar_segments(&f).is_some());
        let mut g = f.clone();
        g.system = SpaceGroup::Unreadable;
        assert!(bar_segments(&g).is_none());
        if let SpaceGroup::Read(d) = &mut f.data {
            d.disk_used = None;
        }
        assert!(bar_segments(&f).is_none());
    }
}
