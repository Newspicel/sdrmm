use std::collections::{HashMap, HashSet};

use sdrmm_wire::cps::{
    Channel, ChannelMode, Codeplug, ConversionIssue, ConversionReport, EncryptionKey, IssueScope,
    IssueSeverity, RadioLimits, RadioSettingList, ScanTarget, Tone,
};

use crate::{
    catalog::UniqueNames,
    letters::Letters,
    settings::{self, Links},
};

#[derive(Default)]
struct Issues(Vec<ConversionIssue>);

impl Issues {
    fn push(
        &mut self,
        severity: IssueSeverity,
        scope: IssueScope,
        item: &str,
        field: Option<&str>,
        message: String,
    ) {
        let mut issue = ConversionIssue::new(severity, scope, message).item(item);
        if let Some(field) = field {
            issue = issue.field(field);
        }
        self.0.push(issue);
    }
}

struct Renames(HashMap<String, String>);

impl Renames {
    fn resolve(&self, name: &str) -> Option<&String> {
        self.0.get(name)
    }
}

fn kind_name(scope: IssueScope) -> &'static str {
    match scope {
        IssueScope::RadioId => "Radio ID",
        IssueScope::Contact => "Contact",
        IssueScope::GroupList => "Group list",
        IssueScope::Channel => "Channel",
        IssueScope::Zone => "Zone",
        IssueScope::ScanList => "Scan list",
        IssueScope::Key => "Key",
        IssueScope::Settings | IssueScope::Extension => "Item",
    }
}

fn rename_all(
    names: &[String],
    max_len: u32,
    letters: Letters,
    scope: IssueScope,
    issues: &mut Issues,
) -> (Vec<String>, Renames) {
    let max_len = max_len.max(1) as usize;
    let mut unique = UniqueNames::spelled_in(letters);
    let mut mapped = Vec::with_capacity(names.len());
    let mut renames = HashMap::with_capacity(names.len());
    for name in names {
        let claimed = unique.claim(&letters.spell(name, max_len), kind_name(scope), max_len);
        if &claimed != name {
            issues.push(
                IssueSeverity::Adjusted,
                scope,
                name,
                Some("name"),
                format!("renamed to {claimed:?} to fit this radio"),
            );
        }
        renames
            .entry(name.clone())
            .or_insert_with(|| claimed.clone());
        mapped.push(claimed);
    }
    (mapped, Renames(renames))
}

fn keep<T>(items: &mut Vec<T>, limit: u32, scope: IssueScope, issues: &mut Issues, label: &str)
where
    T: Clone,
{
    let limit = limit as usize;
    if items.len() <= limit {
        return;
    }
    let dropped = items.len() - limit;
    items.truncate(limit);
    issues.push(
        IssueSeverity::Dropped,
        scope,
        label,
        None,
        format!("{dropped} of them do not fit; this radio holds {limit}"),
    );
}

fn default_id_name(codeplug: &Codeplug) -> Option<String> {
    codeplug
        .settings
        .default_radio_id
        .as_ref()
        .filter(|name| codeplug.radio_ids.iter().any(|id| &id.name == *name))
        .or_else(|| codeplug.radio_ids.first().map(|id| &id.name))
        .cloned()
}

/// A radio without an ID list stores the number in the channel, where its limit does not apply.
fn keep_radio_ids(out: &mut Codeplug, limits: &RadioLimits, issues: &mut Issues) {
    let in_channel = limits.features.per_channel_radio_id && !limits.features.named_radio_ids;
    if !in_channel || out.radio_ids.len() <= limits.radio_ids as usize {
        keep(
            &mut out.radio_ids,
            limits.radio_ids,
            IssueScope::RadioId,
            issues,
            "radio IDs",
        );
        return;
    }
    let mut used: HashSet<String> = out
        .channels
        .iter()
        .filter_map(|channel| match &channel.mode {
            ChannelMode::Dmr(dmr) => dmr.radio_id.clone(),
            ChannelMode::Fm(_) => None,
        })
        .collect();
    used.extend(default_id_name(out));
    let before = out.radio_ids.len();
    out.radio_ids.retain(|id| used.contains(&id.name));
    let dropped = before - out.radio_ids.len();
    if dropped > 0 {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::RadioId,
            "radio IDs",
            None,
            format!("{dropped} of them are used by no channel"),
        );
    }
}

fn round_to_step(hz: u64, step: u64) -> u64 {
    if step <= 1 {
        return hz;
    }
    (hz + step / 2) / step * step
}

#[must_use]
pub fn fit(
    source: &Codeplug,
    target_model: &str,
    limits: &RadioLimits,
) -> (Codeplug, ConversionReport) {
    let before = source.counts();
    let mut issues = Issues::default();
    let mut out = source.clone();
    out.version = sdrmm_wire::cps::CODEPLUG_VERSION;

    drop_what_does_not_fit(&mut out, limits, &mut issues);
    let renamed = rename_everything(&mut out, limits, &mut issues);
    fit_group_lists(&mut out, limits, &renamed, &mut issues);
    fit_zones(&mut out, limits, &renamed, &mut issues);
    fit_scan_lists(&mut out, limits, &renamed, &mut issues);
    fit_channels(&mut out, limits, &renamed, &mut issues);
    link_settings(&mut out, &renamed);

    let report = ConversionReport {
        target_model: target_model.to_owned(),
        source_model: source.meta.source_model.clone(),
        before,
        after: out.counts(),
        issues: coalesce(issues.0),
    };
    (out, report)
}

struct Renamed {
    radio_ids: Renames,
    keys: Renames,
    contacts: Renames,
    group_lists: Renames,
    scan_lists: Renames,
    channels: Renames,
    zones: Renames,
}

fn link_settings(out: &mut Codeplug, renamed: &Renamed) {
    let links = Links::default()
        .with(RadioSettingList::Channels, &renamed.channels.0)
        .with(RadioSettingList::Contacts, &renamed.contacts.0)
        .with(RadioSettingList::Zones, &renamed.zones.0)
        .with(RadioSettingList::ScanLists, &renamed.scan_lists.0);
    settings::rename(out, &links);
}

fn drop_what_does_not_fit(out: &mut Codeplug, limits: &RadioLimits, issues: &mut Issues) {
    keep(
        &mut out.contacts,
        limits.contacts,
        IssueScope::Contact,
        issues,
        "contacts",
    );
    keep(
        &mut out.group_lists,
        limits.group_lists,
        IssueScope::GroupList,
        issues,
        "group lists",
    );
    keep(
        &mut out.zones,
        limits.zones,
        IssueScope::Zone,
        issues,
        "zones",
    );
    keep(
        &mut out.scan_lists,
        limits.scan_lists,
        IssueScope::ScanList,
        issues,
        "scan lists",
    );
    out.channels
        .retain(|channel| retain_channel(channel, limits, issues));
    keep(
        &mut out.channels,
        limits.channels,
        IssueScope::Channel,
        issues,
        "channels",
    );
    keep_radio_ids(out, limits, issues);
    out.keys.retain(|key| retain_key(key, limits, issues));
    keep(&mut out.keys, limits.keys, IssueScope::Key, issues, "keys");
}

fn retain_key(key: &EncryptionKey, limits: &RadioLimits, issues: &mut Issues) -> bool {
    let reason = if !limits.key_kinds.contains(&key.kind) {
        format!("this radio has no {}", key.kind.label())
    } else if key.bytes().is_none() {
        format!(
            "{} takes {} hex digits",
            key.kind.label(),
            key.kind.key_bytes() * 2
        )
    } else {
        return true;
    };
    issues.push(
        IssueSeverity::Dropped,
        IssueScope::Key,
        &key.name,
        None,
        reason,
    );
    false
}

fn rename_everything(out: &mut Codeplug, limits: &RadioLimits, issues: &mut Issues) -> Renamed {
    let letters = if limits.features.unicode_names {
        Letters::Utf16
    } else {
        Letters::Gbk
    };
    let (radio_id_names, radio_ids) = rename_all(
        &names_of(out.radio_ids.iter().map(|item| &item.name)),
        limits.radio_id_name_len,
        letters,
        IssueScope::RadioId,
        issues,
    );
    let (key_names, keys) = rename_all(
        &names_of(out.keys.iter().map(|item| &item.name)),
        limits.key_name_len,
        letters,
        IssueScope::Key,
        issues,
    );
    let (contact_names, contacts) = rename_all(
        &names_of(out.contacts.iter().map(|item| &item.name)),
        limits.contact_name_len,
        letters,
        IssueScope::Contact,
        issues,
    );
    let (group_names, group_lists) = rename_all(
        &names_of(out.group_lists.iter().map(|item| &item.name)),
        limits.group_list_name_len,
        letters,
        IssueScope::GroupList,
        issues,
    );
    let (zone_names, zones) = rename_all(
        &names_of(out.zones.iter().map(|item| &item.name)),
        limits.zone_name_len,
        letters,
        IssueScope::Zone,
        issues,
    );
    let (scan_names, scan_lists) = rename_all(
        &names_of(out.scan_lists.iter().map(|item| &item.name)),
        limits.scan_list_name_len,
        letters,
        IssueScope::ScanList,
        issues,
    );
    let (channel_names, channels) = rename_all(
        &names_of(out.channels.iter().map(|item| &item.name)),
        limits.channel_name_len,
        letters,
        IssueScope::Channel,
        issues,
    );

    apply_names(
        out.radio_ids.iter_mut().map(|item| &mut item.name),
        &radio_id_names,
    );
    apply_names(out.keys.iter_mut().map(|item| &mut item.name), &key_names);
    apply_names(
        out.contacts.iter_mut().map(|item| &mut item.name),
        &contact_names,
    );
    apply_names(
        out.group_lists.iter_mut().map(|item| &mut item.name),
        &group_names,
    );
    apply_names(out.zones.iter_mut().map(|item| &mut item.name), &zone_names);
    apply_names(
        out.scan_lists.iter_mut().map(|item| &mut item.name),
        &scan_names,
    );
    apply_names(
        out.channels.iter_mut().map(|item| &mut item.name),
        &channel_names,
    );

    out.settings.default_radio_id = out
        .settings
        .default_radio_id
        .as_deref()
        .and_then(|name| radio_ids.resolve(name).cloned());

    Renamed {
        radio_ids,
        keys,
        contacts,
        group_lists,
        scan_lists,
        channels,
        zones,
    }
}

fn fit_group_lists(
    out: &mut Codeplug,
    limits: &RadioLimits,
    renamed: &Renamed,
    issues: &mut Issues,
) {
    for list in &mut out.group_lists {
        let before = list.contacts.len();
        list.contacts = list
            .contacts
            .iter()
            .filter_map(|name| renamed.contacts.resolve(name).cloned())
            .take(limits.group_list_members as usize)
            .collect();
        if list.contacts.len() != before {
            issues.push(
                IssueSeverity::Dropped,
                IssueScope::GroupList,
                &list.name,
                Some("contacts"),
                format!(
                    "{} of {before} contacts were dropped",
                    before - list.contacts.len()
                ),
            );
        }
    }
}

fn fit_zones(out: &mut Codeplug, limits: &RadioLimits, renamed: &Renamed, issues: &mut Issues) {
    for zone in &mut out.zones {
        if !limits.features.dual_zone_lists && !zone.channels_b.is_empty() {
            issues.push(
                IssueSeverity::Adjusted,
                IssueScope::Zone,
                &zone.name,
                Some("channels_b"),
                "this radio keeps one channel list per zone; the B list was appended".to_owned(),
            );
            let folded = std::mem::take(&mut zone.channels_b);
            zone.channels_a.extend(folded);
        }
        let before = zone.channels_a.len();
        zone.channels_a = zone
            .channels_a
            .iter()
            .filter_map(|name| renamed.channels.resolve(name).cloned())
            .take(limits.zone_channels as usize)
            .collect();
        zone.channels_b = zone
            .channels_b
            .iter()
            .filter_map(|name| renamed.channels.resolve(name).cloned())
            .take(limits.zone_channels as usize)
            .collect();
        for current in [&mut zone.current_a, &mut zone.current_b] {
            *current = current
                .take()
                .and_then(|name| renamed.channels.resolve(&name).cloned())
                .filter(|name| zone.channels_a.contains(name) || zone.channels_b.contains(name));
        }
        if !limits.features.hidden_zones && zone.hidden.take() == Some(true) {
            issues.push(
                IssueSeverity::Dropped,
                IssueScope::Zone,
                &zone.name,
                Some("hidden"),
                "this radio cannot hide a zone".to_owned(),
            );
        }
        if zone.channels_a.len() != before {
            issues.push(
                IssueSeverity::Dropped,
                IssueScope::Zone,
                &zone.name,
                Some("channels"),
                format!(
                    "{} of {before} channels were dropped",
                    before - zone.channels_a.len()
                ),
            );
        }
    }
}

fn fit_scan_lists(
    out: &mut Codeplug,
    limits: &RadioLimits,
    renamed: &Renamed,
    issues: &mut Issues,
) {
    if !limits.features.scan_lists && !out.scan_lists.is_empty() {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::ScanList,
            "scan lists",
            None,
            "this radio has no scan lists".to_owned(),
        );
        out.scan_lists.clear();
    }

    for list in &mut out.scan_lists {
        let before = list.channels.len();
        list.channels = list
            .channels
            .iter()
            .filter_map(|name| renamed.channels.resolve(name).cloned())
            .take(limits.scan_list_members as usize)
            .collect();
        if list.channels.len() != before {
            issues.push(
                IssueSeverity::Dropped,
                IssueScope::ScanList,
                &list.name,
                Some("channels"),
                format!(
                    "{} of {before} channels were dropped",
                    before - list.channels.len()
                ),
            );
        }
        for (target, field) in [
            (&mut list.primary, "primary"),
            (&mut list.secondary, "secondary"),
        ] {
            let wanted = target.take();
            let had_one = wanted.is_some();
            *target = resolve_target(wanted, &renamed.channels);
            if had_one && target.is_none() {
                issues.push(
                    IssueSeverity::Dropped,
                    IssueScope::ScanList,
                    &list.name,
                    Some(field),
                    "its channel is missing".to_owned(),
                );
            }
        }
    }
}

fn fit_channels(out: &mut Codeplug, limits: &RadioLimits, renamed: &Renamed, issues: &mut Issues) {
    for channel in &mut out.channels {
        channel.rx_hz = round_to_step(channel.rx_hz, limits.frequency_step_hz);
        channel.tx_hz = round_to_step(channel.tx_hz, limits.frequency_step_hz);
        let wanted = channel.power;
        channel.power = limits.nearest_power(wanted);
        if channel.power != wanted {
            issues.push(
                IssueSeverity::Adjusted,
                IssueScope::Channel,
                &channel.name,
                Some("power"),
                format!("{wanted:?} is not offered; using {:?}", channel.power),
            );
        }
        fit_receive_only(channel, limits, issues);
        if limits.features.scan_lists {
            relink(
                &mut channel.scan_list,
                &renamed.scan_lists,
                &channel.name,
                "scan_list",
                issues,
            );
        } else {
            channel.scan_list = None;
        }
        fit_channel_mode(channel, limits, renamed, issues);
        fit_key(channel, renamed, issues);
    }
}

/// Without its key a radio would talk in the clear on a channel meant to be private, so there it
/// only listens.
fn fit_key(channel: &mut Channel, renamed: &Renamed, issues: &mut Issues) {
    let ChannelMode::Dmr(dmr) = &mut channel.mode else {
        return;
    };
    let had_key = dmr.key.is_some();
    relink(&mut dmr.key, &renamed.keys, &channel.name, "key", issues);
    if had_key && dmr.key.is_none() && !channel.rx_only {
        channel.rx_only = true;
        issues.push(
            IssueSeverity::Adjusted,
            IssueScope::Channel,
            &channel.name,
            Some("rx_only"),
            "receive only, because its key is missing".to_owned(),
        );
    }
}

fn fit_receive_only(channel: &mut Channel, limits: &RadioLimits, issues: &mut Issues) {
    if !channel.rx_only || limits.features.receive_only {
        return;
    }
    channel.rx_only = false;
    issues.push(
        IssueSeverity::Dropped,
        IssueScope::Channel,
        &channel.name,
        Some("rx_only"),
        format!(
            "receive only is lost; PTT transmits on {} Hz",
            channel.tx_hz
        ),
    );
}

fn relink(
    link: &mut Option<String>,
    names: &Renames,
    channel: &str,
    field: &str,
    issues: &mut Issues,
) {
    let Some(wanted) = link.take() else {
        return;
    };
    *link = names.resolve(&wanted).cloned();
    if link.is_none() {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::Channel,
            channel,
            Some(field),
            format!("{wanted:?} does not exist on this radio"),
        );
    }
}

fn fit_channel_mode(
    channel: &mut Channel,
    limits: &RadioLimits,
    renamed: &Renamed,
    issues: &mut Issues,
) {
    let name = channel.name.clone();
    match &mut channel.mode {
        ChannelMode::Fm(fm) => {
            if limits.features.dcs_tones {
                return;
            }
            for (tone, field) in [(&mut fm.rx_tone, "rx_tone"), (&mut fm.tx_tone, "tx_tone")] {
                if matches!(tone, Some(Tone::Dcs { .. })) {
                    issues.push(
                        IssueSeverity::Dropped,
                        IssueScope::Channel,
                        &name,
                        Some(field),
                        "this radio has no DCS codes".to_owned(),
                    );
                    *tone = None;
                }
            }
        }
        ChannelMode::Dmr(dmr) => {
            relink(
                &mut dmr.contact,
                &renamed.contacts,
                &name,
                "contact",
                issues,
            );
            if limits.features.group_lists {
                relink(
                    &mut dmr.group_list,
                    &renamed.group_lists,
                    &name,
                    "group_list",
                    issues,
                );
            } else {
                dmr.group_list = None;
            }
            relink(
                &mut dmr.radio_id,
                &renamed.radio_ids,
                &name,
                "radio_id",
                issues,
            );
            if !limits.features.per_channel_radio_id && dmr.radio_id.take().is_some() {
                issues.push(
                    IssueSeverity::Dropped,
                    IssueScope::Channel,
                    &name,
                    Some("radio_id"),
                    "this radio has no ID per channel".to_owned(),
                );
            }
        }
    }
}

const REPEAT_LIMIT: usize = 5;

fn coalesce(issues: Vec<ConversionIssue>) -> Vec<ConversionIssue> {
    let mut counts: HashMap<(IssueSeverity, IssueScope, Option<String>, String), usize> =
        HashMap::new();
    for issue in &issues {
        *counts
            .entry((
                issue.severity,
                issue.scope,
                issue.field.clone(),
                issue.message.clone(),
            ))
            .or_default() += 1;
    }
    let mut seen: HashSet<(IssueSeverity, IssueScope, Option<String>, String)> = HashSet::new();
    let mut out = Vec::with_capacity(issues.len());
    for issue in issues {
        let key = (
            issue.severity,
            issue.scope,
            issue.field.clone(),
            issue.message.clone(),
        );
        let repeats = counts.get(&key).copied().unwrap_or(1);
        if repeats <= REPEAT_LIMIT {
            out.push(issue);
            continue;
        }
        if seen.insert(key) {
            out.push(ConversionIssue {
                item: Some(format!("{repeats} entries")),
                ..issue
            });
        }
    }
    out
}

fn names_of<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    names.cloned().collect()
}

fn apply_names<'a>(targets: impl Iterator<Item = &'a mut String>, names: &[String]) {
    for (target, name) in targets.zip(names) {
        target.clone_from(name);
    }
}

fn resolve_target(target: Option<ScanTarget>, channels: &Renames) -> Option<ScanTarget> {
    match target {
        Some(ScanTarget::Channel { name }) => channels
            .resolve(&name)
            .cloned()
            .map(|name| ScanTarget::Channel { name }),
        other => other,
    }
}

fn retain_channel(channel: &Channel, limits: &RadioLimits, issues: &mut Issues) -> bool {
    if !limits.supports(channel.mode.kind()) {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::Channel,
            &channel.name,
            Some("mode"),
            format!("this radio has no {:?} channels", channel.mode.kind()),
        );
        return false;
    }
    if !limits.can_receive(channel.rx_hz) {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::Channel,
            &channel.name,
            Some("rx_hz"),
            format!("{} Hz is outside every receive band", channel.rx_hz),
        );
        return false;
    }
    let locked = channel.rx_only && limits.features.receive_only;
    if !locked && !limits.can_transmit(channel.tx_hz) {
        issues.push(
            IssueSeverity::Dropped,
            IssueScope::Channel,
            &channel.name,
            Some("tx_hz"),
            format!("{} Hz is outside every transmit band", channel.tx_hz),
        );
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::cps::{
        Bandwidth, ChannelKind, Contact, ContactKind, DmrChannel, FmChannel, FrequencyRange,
        GroupList, KeyKind, Power, RadioFeatures, Zone,
    };

    use super::*;

    fn narrow_limits() -> RadioLimits {
        RadioLimits {
            keys: 2,
            key_name_len: 8,
            key_kinds: vec![KeyKind::Arc4],
            channels: 32,
            contacts: 8,
            group_lists: 2,
            group_list_members: 2,
            zones: 2,
            zone_channels: 2,
            scan_lists: 1,
            scan_list_members: 4,
            radio_ids: 1,
            channel_name_len: 6,
            contact_name_len: 6,
            group_list_name_len: 8,
            zone_name_len: 8,
            scan_list_name_len: 8,
            radio_id_name_len: 8,
            rx_ranges: vec![FrequencyRange::new(144_000_000, 148_000_000)],
            tx_ranges: vec![FrequencyRange::new(144_000_000, 148_000_000)],
            powers: vec![Power::Low, Power::High],
            modes: vec![ChannelKind::Fm],
            frequency_step_hz: 1_000,
            features: RadioFeatures {
                dual_zone_lists: false,
                hidden_zones: false,
                per_channel_radio_id: false,
                scan_lists: true,
                group_lists: true,
                dcs_tones: false,
                talkaround: false,
                named_radio_ids: true,
                receive_only: false,
                unicode_names: false,
            },
        }
    }

    fn fm(name: &str, rx: u64) -> Channel {
        Channel {
            name: name.to_owned(),
            rx_hz: rx,
            tx_hz: rx,
            power: Power::Max,
            mode: ChannelMode::Fm(FmChannel {
                bandwidth: Bandwidth::Wide,
                tx_tone: Some(Tone::Dcs {
                    code: 23,
                    inverted: false,
                }),
                ..FmChannel::default()
            }),
            ..Channel::default()
        }
    }

    #[test]
    fn a_channel_outside_the_radios_bands_is_dropped_and_reported() {
        let mut source = Codeplug::empty();
        source.channels = vec![fm("Two metre", 145_500_000), fm("Seventy cm", 438_500_000)];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels.len(), 1);
        assert_eq!(report.before.channels, 2);
        assert_eq!(report.after.channels, 1);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.field.as_deref() == Some("rx_hz")
                    && issue.severity == IssueSeverity::Dropped)
        );
    }

    #[test]
    fn a_dmr_channel_is_dropped_when_the_radio_is_analogue_only() {
        let mut source = Codeplug::empty();
        source.channels = vec![Channel {
            name: "TG9".to_owned(),
            rx_hz: 145_000_000,
            tx_hz: 145_000_000,
            mode: ChannelMode::Dmr(DmrChannel::default()),
            ..Channel::default()
        }];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert!(fitted.channels.is_empty());
        assert_eq!(report.dropped(), 1);
    }

    #[test]
    fn names_are_shortened_and_every_reference_follows_the_new_name() {
        let mut source = Codeplug::empty();
        source.channels = vec![
            fm("Vienna repeater", 145_600_000),
            fm("Vienna simplex", 145_500_000),
        ];
        source.zones = vec![Zone {
            name: "Vienna".to_owned(),
            channels_a: vec!["Vienna repeater".to_owned()],
            channels_b: vec!["Vienna simplex".to_owned()],
            current_b: Some("Vienna simplex".to_owned()),
            ..Zone::default()
        }];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels[0].name, "Vienna");
        assert_eq!(fitted.channels[1].name, "Vi (2)");
        assert_eq!(
            fitted.zones[0].channels_a,
            vec!["Vienna".to_owned(), "Vi (2)".to_owned()]
        );
        assert!(fitted.zones[0].channels_b.is_empty());
        assert_eq!(fitted.zones[0].current_b.as_deref(), Some("Vi (2)"));
        assert!(fitted.channels.iter().all(|c| c.name.len() <= 6));
        assert!(report.adjusted() >= 2);
    }

    #[test]
    fn a_reference_to_a_repeated_name_keeps_the_first_entry() {
        let mut source = Codeplug::empty();
        source.channels = vec![fm("Local", 145_600_000), fm("Local", 145_500_000)];
        source.zones = vec![Zone {
            name: "Vienna".to_owned(),
            channels_a: vec!["Local".to_owned()],
            channels_b: Vec::new(),
            ..Zone::default()
        }];
        let (fitted, _) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels[0].name, "Local");
        assert_eq!(fitted.channels[1].name, "Lo (2)");
        assert_eq!(fitted.zones[0].channels_a, vec!["Local".to_owned()]);
    }

    #[test]
    fn a_receive_only_channel_is_never_unlocked_in_silence() {
        let locked = |name: &str, tx_hz: u64| Channel {
            rx_only: true,
            tx_hz,
            ..fm(name, 145_500_000)
        };
        let mut source = Codeplug::empty();
        source.channels = vec![locked("Marine", 145_500_000), locked("Far", 160_000_000)];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels.len(), 1);
        assert!(!fitted.channels[0].rx_only);
        let reported = |item: &str, field: &str| {
            report.issues.iter().any(|issue| {
                issue.severity == IssueSeverity::Dropped
                    && issue.item.as_deref() == Some(item)
                    && issue.field.as_deref() == Some(field)
            })
        };
        assert!(reported("Marine", "rx_only"), "{:?}", report.issues);
        assert!(reported("Far", "tx_hz"), "{:?}", report.issues);

        let mut limits = narrow_limits();
        limits.features.receive_only = true;
        let (fitted, _) = fit(&source, "target", &limits);
        assert_eq!(fitted.channels.len(), 2);
        assert!(fitted.channels.iter().all(|channel| channel.rx_only));
    }

    #[test]
    fn names_outside_the_character_set_are_replaced_and_reported() {
        let mut source = Codeplug::empty();
        source.channels = vec![fm("ช่อง", 145_600_000), fm("เมือง", 145_500_000)];
        let (fitted, report) = fit(
            &source,
            "target",
            &RadioLimits {
                channel_name_len: 16,
                ..narrow_limits()
            },
        );
        assert_eq!(fitted.channels[0].name, "Channel");
        assert_eq!(fitted.channels[1].name, "Channel (2)");
        assert_eq!(
            report
                .issues
                .iter()
                .filter(|issue| issue.field.as_deref() == Some("name"))
                .count(),
            2
        );
    }

    #[test]
    fn a_channel_that_loses_its_links_is_named() {
        let mut limits = narrow_limits();
        limits.modes.push(ChannelKind::Dmr);
        let mut source = Codeplug::empty();
        source.channels = vec![Channel {
            mode: ChannelMode::Dmr(DmrChannel {
                contact: Some("Gone".to_owned()),
                radio_id: Some("Club".to_owned()),
                ..DmrChannel::default()
            }),
            ..fm("TG9", 145_000_000)
        }];
        let (_, report) = fit(&source, "target", &limits);
        for field in ["contact", "radio_id"] {
            assert!(
                report.issues.iter().any(|issue| {
                    issue.item.as_deref() == Some("TG9") && issue.field.as_deref() == Some(field)
                }),
                "{field}: {:?}",
                report.issues
            );
        }
    }

    #[test]
    fn ids_kept_in_channels_do_not_count_against_the_list() {
        let mut limits = narrow_limits();
        limits.modes.push(ChannelKind::Dmr);
        limits.features.per_channel_radio_id = true;
        limits.features.named_radio_ids = false;
        let mut source = Codeplug::empty();
        source.radio_ids = ["Spare", "Club", "Home"]
            .into_iter()
            .zip(1..)
            .map(|(name, number)| sdrmm_wire::cps::RadioId {
                name: name.to_owned(),
                number,
            })
            .collect();
        source.settings.default_radio_id = Some("Home".to_owned());
        source.channels = vec![Channel {
            mode: ChannelMode::Dmr(DmrChannel {
                radio_id: Some("Club".to_owned()),
                ..DmrChannel::default()
            }),
            ..fm("TG9", 145_000_000)
        }];
        let (fitted, _) = fit(&source, "target", &limits);
        let numbers: Vec<u32> = fitted.radio_ids.iter().map(|id| id.number).collect();
        assert_eq!(numbers, vec![2, 3]);
        assert_eq!(fitted.settings.default_radio_id.as_deref(), Some("Home"));
        let ChannelMode::Dmr(dmr) = &fitted.channels[0].mode else {
            panic!("still a DMR channel");
        };
        assert_eq!(dmr.radio_id.as_deref(), Some("Club"));
    }

    #[test]
    fn power_snaps_to_the_nearest_setting_the_radio_offers() {
        let mut source = Codeplug::empty();
        source.channels = vec![fm("Local", 145_000_000)];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels[0].power, Power::High);
        assert!(
            report
                .issues
                .iter()
                .any(|issue| issue.field.as_deref() == Some("power"))
        );
    }

    #[test]
    fn a_dcs_tone_is_dropped_on_a_radio_without_dcs() {
        let mut source = Codeplug::empty();
        source.channels = vec![fm("Local", 145_000_000)];
        let (fitted, _) = fit(&source, "target", &narrow_limits());
        let ChannelMode::Fm(fm) = &fitted.channels[0].mode else {
            panic!("still an FM channel");
        };
        assert!(fm.tx_tone.is_none());
    }

    #[test]
    fn group_list_members_are_trimmed_and_dangling_references_disappear() {
        let mut source = Codeplug::empty();
        source.contacts = vec![
            Contact {
                name: "One".to_owned(),
                kind: ContactKind::Group,
                number: 1,
                ring: false,
            },
            Contact {
                name: "Two".to_owned(),
                kind: ContactKind::Group,
                number: 2,
                ring: false,
            },
        ];
        source.group_lists = vec![GroupList {
            name: "All".to_owned(),
            contacts: vec!["One".to_owned(), "Two".to_owned(), "Missing".to_owned()],
        }];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.group_lists[0].contacts.len(), 2);
        assert!(report.dropped() >= 1);
    }

    #[test]
    fn one_change_repeated_across_many_entries_is_reported_once_with_a_count() {
        let mut source = Codeplug::empty();
        source.channels = (0..12)
            .map(|index| fm(&format!("Ch{index}"), 145_000_000))
            .collect();
        let (_, report) = fit(&source, "target", &narrow_limits());
        let power: Vec<_> = report
            .issues
            .iter()
            .filter(|issue| issue.field.as_deref() == Some("power"))
            .collect();
        assert_eq!(power.len(), 1);
        assert_eq!(power[0].item.as_deref(), Some("12 entries"));
    }

    #[test]
    fn a_handful_of_changes_still_name_each_entry() {
        let mut source = Codeplug::empty();
        source.channels = (0..3)
            .map(|index| fm(&format!("Ch{index}"), 145_000_000))
            .collect();
        let (_, report) = fit(&source, "target", &narrow_limits());
        let power: Vec<_> = report
            .issues
            .iter()
            .filter(|issue| issue.field.as_deref() == Some("power"))
            .collect();
        assert_eq!(power.len(), 3);
        assert_eq!(power[0].item.as_deref(), Some("Ch0"));
    }

    #[test]
    fn a_codeplug_that_already_fits_reports_nothing() {
        let mut source = Codeplug::empty();
        source.channels = vec![Channel {
            name: "Local".to_owned(),
            rx_hz: 145_000_000,
            tx_hz: 145_000_000,
            power: Power::High,
            mode: ChannelMode::Fm(FmChannel::default()),
            ..Channel::default()
        }];
        let (fitted, report) = fit(&source, "target", &narrow_limits());
        assert_eq!(fitted.channels, source.channels);
        assert!(report.is_clean(), "{:?}", report.issues);
    }

    #[test]
    fn a_channel_that_loses_its_key_stops_transmitting() {
        let mut source = Codeplug::empty();
        source.keys = vec![
            EncryptionKey::new("Team", KeyKind::Arc4, 1, &[1, 2, 3, 4, 5]),
            EncryptionKey::new("Long", KeyKind::Aes256, 2, &[7; 32]),
        ];
        source.channels = ["Team", "Long"]
            .map(|key| Channel {
                name: key.to_owned(),
                rx_hz: 145_000_000,
                tx_hz: 145_000_000,
                mode: ChannelMode::Dmr(DmrChannel {
                    key: Some(key.to_owned()),
                    ..DmrChannel::default()
                }),
                ..Channel::default()
            })
            .to_vec();
        let limits = RadioLimits {
            modes: vec![ChannelKind::Dmr],
            ..narrow_limits()
        };
        let (fitted, report) = fit(&source, "target", &limits);
        assert_eq!(fitted.keys, source.keys[..1]);
        assert_eq!(
            fitted
                .channels
                .iter()
                .map(|channel| channel.rx_only)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(report.dropped(), 2);
    }
}
