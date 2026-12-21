//! The sidebar of mounted Btrfs filesystems.
use super::*;

/// Rebuilds the sidebar. If the filesystems are the same, the
/// rows are updated in place: neither the selection nor the focus is lost.
pub(super) fn fill_sidebar(ui: &Rc<Ui>) {
    let list = ui.filesystems.borrow().clone();
    let keep = ui.selected.borrow().clone();
    if list.is_empty() {
        ui.list.remove_all();
        ui.sidebar_rows.borrow_mut().clear();
        ui.selected.replace(None);
        ui.title.set_title(crate::app_name());
        ui.title.set_subtitle("");
        ui.stack.set_visible_child_name("empty");
        return;
    }
    let same = {
        let rows = ui.sidebar_rows.borrow();
        rows.len() == list.len() && rows.iter().zip(&list).all(|(r, f)| r.uuid == f.uuid)
    };
    if !same {
        ui.list.remove_all();
        ui.sidebar_rows.borrow_mut().clear();
        for f in &list {
            let entry = VolumeRow::new(&f.uuid);
            ui.list.append(&entry.row);
            ui.sidebar_rows.borrow_mut().push(entry);
        }
    }
    for (entry, f) in ui.sidebar_rows.borrow().iter().zip(&list) {
        let scrub = scrub_for(ui, &f.uuid);
        let alert = routines_for(ui, &f.uuid).alert.borrow().clone();
        sidebar_row(entry, f, &scrub.state.borrow(), alert.as_ref());
    }
    let idx = keep.and_then(|u| list.iter().position(|f| f.uuid == u)).unwrap_or(0);
    let row = ui.list.row_at_index(idx as i32);
    if ui.list.selected_row() != row {
        ui.filling.set(true);
        ui.list.select_row(row.as_ref());
        ui.filling.set(false);
    }
    ui.selected.replace(list.get(idx).map(|f| f.uuid.clone()));
    show_selected(ui);
}

pub(super) struct VolumeRow {
    pub(super) uuid: String,
    pub(super) row: gtk::ListBoxRow,
    pub(super) usage: gtk::Label,
    pub(super) mounts: gtk::Box,
    pub(super) separator: gtk::Separator,
    pub(super) devices: gtk::Box,
    pub(super) suffix: gtk::Box,
}

impl VolumeRow {
    pub(super) fn new(uuid: &str) -> Self {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(5)
            .margin_top(8)
            .margin_bottom(8)
            .margin_start(10)
            .margin_end(10)
            .build();
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let usage = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["heading"])
            .build();
        let suffix = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
        header.append(&usage);
        header.append(&suffix);
        content.append(&header);
        let mounts = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let devices = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        content.append(&mounts);
        content.append(&separator);
        content.append(&devices);
        let row = gtk::ListBoxRow::builder().child(&content).activatable(true).build();
        Self { uuid: uuid.to_owned(), row, usage, mounts, separator, devices, suffix }
    }
}

// Keep each path independent so ellipsizing one never hides later entries.
pub(super) fn update_group(group: &gtk::Box, lines: &[String]) {
    let mut next = group.first_child();
    for text in lines {
        let label = match next.take() {
            Some(child) => {
                next = child.next_sibling();
                child.downcast::<gtk::Label>().unwrap()
            }
            None => {
                let label = gtk::Label::builder()
                    .xalign(0.0)
                    .single_line_mode(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(["caption", "dim-label"])
                    .build();
                group.append(&label);
                label
            }
        };
        if label.label().as_str() != text {
            label.set_label(text);
            label.set_tooltip_text(Some(text));
        }
    }
    while let Some(child) = next {
        next = child.next_sibling();
        group.remove(&child);
    }
    group.set_visible(!lines.is_empty());
}

pub(super) fn sidebar_groups(f: &Filesystem) -> (&[String], Vec<String>) {
    let devices = f.devices.iter().map(|d| format!("/dev/{}", d.node))
        .chain(f.missing.iter().map(|id| crate::trf!("Device no. {id} is missing", id = id)))
        .collect::<Vec<_>>();
    (&f.mounts, devices)
}

pub(super) fn sidebar_row(entry: &VolumeRow, f: &Filesystem, scrub: &ScrubState, routine_alert: Option<&(String, String)>) {
    let usage = match f.physical_usage() {
        Some((used, total)) => format!("{} / {} · {:.0}%", overview::size(used),
            overview::size(total), used as f64 * 100.0 / total as f64),
        None => crate::i18n::tr("Unknown size").to_owned(),
    };
    entry.usage.set_label(&usage);
    entry.usage.set_tooltip_text(Some(&format!("{}\n{usage}", f.title())));
    let (mounts, devices) = sidebar_groups(f);
    update_group(&entry.mounts, mounts);
    update_group(&entry.devices, &devices);
    let description = format!("{usage}\n{}\n{}", mounts.join("\n"), devices.join("\n"));
    entry.row.update_property(&[gtk::accessible::Property::Label(description.trim())]);
    entry.separator.set_visible(!mounts.is_empty() && !devices.is_empty());
    let suffix = &entry.suffix;
    while let Some(c) = suffix.first_child() {
        suffix.remove(&c);
    }

    if let Some(op) = &f.exclusive_op {
        let running = !op.contains("paused");
        let w: gtk::Widget = if running {
            gtk::Spinner::builder().spinning(true).build().upcast()
        } else {
            gtk::Image::from_icon_name("media-playback-pause-symbolic").upcast()
        };
        w.set_tooltip_text(Some(overview::exclusive_op_label(op)));
        suffix.append(&w);
    }
    if scrub.running() {
        let spinner = gtk::Spinner::builder().spinning(true).tooltip_text(crate::i18n::tr("Scrub running")).build();
        suffix.append(&spinner);
    }
    let problems = overview::problems(f, scrub.status.as_ref(), routine_alert);
    if !problems.is_empty() {
        let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
        icon.add_css_class("warning");
        let text: Vec<&str> = problems.iter().map(|p| p.title.as_str()).collect();
        icon.set_tooltip_text(Some(&text.join("\n")));
        icon.update_property(&[gtk::accessible::Property::Label(&text.join(". "))]);
        suffix.append(&icon);
    }
}

/// With the sidebar and the content side by side, clicking the selected volume
/// does nothing, so it does not react to the pointer. When collapsed it opens
/// the content again, so it keeps its feedback.
pub(super) fn mark_current(ui: &Rc<Ui>) {
    let selected = ui.list.selected_row();
    for entry in ui.sidebar_rows.borrow().iter() {
        let row = &entry.row;
        let current = !ui.split.is_collapsed() && selected.as_ref() == Some(row);
        if current { row.add_css_class("current") } else { row.remove_css_class("current") }
    }
}

#[cfg(test)]
mod sidebar_tests {
    use super::*;

    #[test]
    pub(super) fn shows_every_mount_and_device_in_separate_groups() {
        let mut f = sysfs::tests::sample();
        f.label = "Data".into();
        f.mounts = vec!["/".into(), "/home".into(), "/mnt/long path".into()];
        f.devices.push(sysfs::Device { node: "sdb".into(), size: None });
        let (mounts, devices) = sidebar_groups(&f);
        assert_eq!(mounts, ["/", "/home", "/mnt/long path"]);
        assert_eq!(devices, ["/dev/sda", "/dev/sdb"]);
        f.mounts.clear();
        f.label.clear();
        assert_eq!(sidebar_groups(&f), (&[][..], devices));
    }
}
