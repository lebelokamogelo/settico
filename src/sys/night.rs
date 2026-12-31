//! Only replace schedules produced here and still byte-for-byte unchanged.
use super::{Change, Cmd, Error, Result, config_dir};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schedule {
    pub kelvin: u16,
    pub start: u8,
    pub end: u8,
}
impl Default for Schedule {
    fn default() -> Self {
        Self { kelvin: 4500, start: 21, end: 7 }
    }
}

fn path() -> PathBuf {
    config_dir().join("hypr/hyprsunset.conf")
}
impl Schedule {
    fn render(self) -> Result<String> {
        let Self { kelvin, start, end } = self;
        if !(2500..=6500).contains(&kelvin) || start >= 24 || end >= 24 || start == end {
            return Err(Error::new(
                "Choose different start and end hours and a temperature between 2500 and 6500 K.",
            ));
        }
        let warm = format!("profile {{\n    time = {start}:00\n    temperature = {kelvin}\n}}\n");
        let clear = format!("profile {{\n    time = {end}:00\n    identity = true\n}}\n");
        let profiles = if start < end { warm + &clear } else { clear + &warm };
        Ok(format!("# Night light managed by Settico · {kelvin} {start} {end}\n{profiles}"))
    }
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.lines().next()?.split_whitespace().rev();
        let value = Self {
            end: parts.next()?.parse().ok()?,
            start: parts.next()?.parse().ok()?,
            kelvin: parts.next()?.parse().ok()?,
        };
        (value.render().ok()? == text).then_some(value)
    }
    pub fn load() -> Result<Option<Self>> {
        match std::fs::read_to_string(path()) {
            Ok(text) => Self::parse(&text).map(Some).ok_or_else(|| {
                Error::new("Custom hyprsunset.conf found. Edit it directly to keep your profiles.")
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path().is_symlink() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn save(self) -> Result<Change> {
        Self::load()?;
        Ok(Change::write(path(), self.render()?, vec![]))
    }
    pub fn remove() -> Result<Change> {
        let current = Self::load()?.ok_or_else(|| Error::new("There is no saved schedule."))?;
        Ok(Change::new(super::Op::Remove { path: path(), then: vec![] }).undo(super::Op::Write {
            path: path(),
            text: current.render()?,
            then: vec![],
        }))
    }
}

pub fn start() -> Cmd {
    let cmd = Cmd::new("hyprsunset");
    if matches!(Schedule::load(), Ok(None)) {
        cmd.args(["--temperature", "4500"]).detached()
    } else {
        cmd.detached()
    }
}

#[test]
fn both_time_orders_round_trip_without_accepting_hand_edits() {
    for (start, end) in [(21, 7), (6, 18)] {
        let plan = Schedule { start, end, ..Schedule::default() };
        let text = plan.render().unwrap();
        assert_eq!(Schedule::parse(&text), Some(plan));
        assert_eq!(Schedule::parse(&(text + "# hand edit")), None);
    }
    assert!(Schedule { start: 7, ..Schedule::default() }.render().is_err());
}
