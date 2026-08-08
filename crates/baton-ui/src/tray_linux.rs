//! StatusNotifierItem tray (shown by Waybar's tray module, KDE, GNOME with AppIndicator...).

use crate::common::{self, Action, Entry};
use baton::clip::HistoryEntry;
use baton::ipc::Status;
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};

struct BatonTray {
    status: Option<Status>,
    history: Vec<HistoryEntry>,
}

fn item(label: &str, action: Action, enabled: bool) -> ksni::MenuItem<BatonTray> {
    StandardItem {
        label: label.into(),
        enabled,
        activate: Box::new(move |t: &mut BatonTray| common::run_action(action.clone(), t.status.as_ref())),
        ..Default::default()
    }
    .into()
}

fn convert(entries: Vec<Entry>) -> Vec<ksni::MenuItem<BatonTray>> {
    let mut out = Vec::new();
    let mut radios: Vec<(String, Action, bool)> = Vec::new();
    let flush = |radios: &mut Vec<(String, Action, bool)>, out: &mut Vec<ksni::MenuItem<BatonTray>>| {
        if radios.is_empty() {
            return;
        }
        let actions: Vec<Action> = radios.iter().map(|r| r.1.clone()).collect();
        out.push(
            RadioGroup {
                selected: radios.iter().position(|r| r.2).unwrap_or(usize::MAX),
                select: Box::new(move |t: &mut BatonTray, i| {
                    if let Some(a) = actions.get(i) {
                        common::run_action(a.clone(), t.status.as_ref());
                    }
                }),
                options: radios.drain(..).map(|r| RadioItem { label: r.0, ..Default::default() }).collect(),
            }
            .into(),
        );
    };
    for e in entries {
        if !matches!(e, Entry::Radio { .. }) {
            flush(&mut radios, &mut out);
        }
        match e {
            Entry::Label(l) => out.push(StandardItem { label: l, enabled: false, ..Default::default() }.into()),
            Entry::Item { label, action, enabled } => out.push(item(&label, action, enabled)),
            Entry::Check { label, action, checked } => out.push(
                CheckmarkItem {
                    label,
                    checked,
                    activate: Box::new(move |t: &mut BatonTray| common::run_action(action.clone(), t.status.as_ref())),
                    ..Default::default()
                }
                .into(),
            ),
            Entry::Radio { label, action, selected } => radios.push((label, action, selected)),
            Entry::Sub { label, items } => out.push(SubMenu { label, submenu: convert(items), ..Default::default() }.into()),
            Entry::Separator => out.push(ksni::MenuItem::Separator),
        }
    }
    flush(&mut radios, &mut out);
    out
}

impl ksni::Tray for BatonTray {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "baton".into()
    }

    fn title(&self) -> String {
        "Baton".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let warn = self.status.as_ref().map(|s| !s.warnings.is_empty() || !s.pending_pairs.is_empty()).unwrap_or(false);
        let (rgba, w, h) = common::icon_rgba(common::icon_state(self.status.as_ref()), warn);
        // ksni wants ARGB32 in network byte order.
        let mut argb = Vec::with_capacity(rgba.len());
        for p in rgba.chunks(4) {
            argb.extend_from_slice(&[p[3], p[0], p[1], p[2]]);
        }
        vec![ksni::Icon { width: w as i32, height: h as i32, data: argb }]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: common::tooltip(self.status.as_ref()), ..Default::default() }
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        convert(common::build_menu(self.status.as_ref(), &self.history))
    }
}

pub fn run() -> anyhow::Result<()> {
    let handle = BatonTray { status: None, history: vec![] }.spawn()?;
    common::follow(move |status, history| {
        handle.update(|t| {
            t.status = status;
            t.history = history;
        });
    })
}
