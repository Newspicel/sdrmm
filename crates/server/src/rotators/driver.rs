use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

use sdrmm_engine::Engine;
use sdrmm_wire::{RotatorLead, RotatorMode, RotatorStatus, ServerEvent, SkyPoint, SkyTrack};
use tokio::sync::watch;

use super::{
    Connection, Follow,
    link::{self, Link, LinkError},
    locked,
    plan::{self, Mount, Plan},
};
use crate::{
    AppState,
    control::Lead,
    satellites::unix_now,
    supervise::{Panicked, Thread},
};

const POLL: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(5);
const UNWIRED: &str = "Wire what to point at";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Aim {
    pub(super) target: SkyPoint,
    pub(super) awaiting_pass: bool,
    pub(super) flipped: bool,
}

impl Aim {
    const fn fixed(target: SkyPoint) -> Self {
        Self {
            target,
            awaiting_pass: false,
            flipped: false,
        }
    }
}

pub(super) struct Driver {
    node: String,
    connection: Connection,
    follow: Arc<Mutex<Follow>>,
    statuses: Arc<Mutex<HashMap<String, RotatorStatus>>>,
    predecessor: Option<Thread>,
    engine: Weak<Engine>,
    commands: watch::Receiver<Option<Lead>>,
    sent: Option<SkyPoint>,
    stopped: bool,
    plan: Option<Plan>,
}

impl Driver {
    pub(super) fn new(
        node: String,
        connection: Connection,
        follow: Arc<Mutex<Follow>>,
        statuses: Arc<Mutex<HashMap<String, RotatorStatus>>>,
        predecessor: Option<Thread>,
        state: &AppState,
    ) -> Self {
        Self {
            commands: state.control.follow(&node),
            node,
            connection,
            follow,
            statuses,
            predecessor,
            engine: Arc::downgrade(&state.engine),
            sent: None,
            stopped: false,
            plan: None,
        }
    }

    /// Serves the rotator until its hub lets go of it. A run after a panic opens the link anew.
    pub(super) fn run(&mut self, woken: &mpsc::Receiver<()>) {
        if let Some(predecessor) = self.predecessor.take() {
            predecessor.stop();
        }
        if wait(woken, Duration::ZERO) {
            self.serve(woken);
        }
        locked(&self.statuses).remove(&self.node);
    }

    /// Shows the rotator down with what crashed its driver, until the next run reads it again.
    pub(super) fn shows_crash(&self) -> impl Fn(&Panicked) + Send + 'static {
        let (node, statuses, engine) = (
            self.node.clone(),
            self.statuses.clone(),
            self.engine.clone(),
        );
        move |panicked| {
            let status = RotatorStatus {
                node: node.clone(),
                error: Some(panicked.shown()),
                ..RotatorStatus::default()
            };
            publish(&statuses, &engine, status);
        }
    }

    fn serve(&mut self, woken: &mpsc::Receiver<()>) {
        loop {
            let error = match link::open(&self.connection.link, self.connection.axes) {
                Ok(mut link) => match self.drive(link.as_mut(), woken) {
                    Ok(()) => return,
                    Err(error) => error,
                },
                Err(error) => error,
            };
            self.publish(RotatorStatus {
                node: self.node.clone(),
                error: Some(error.to_string()),
                ..RotatorStatus::default()
            });
            if !wait(woken, RETRY) {
                return;
            }
        }
    }

    fn drive(&mut self, link: &mut dyn Link, woken: &mpsc::Receiver<()>) -> Result<(), LinkError> {
        self.sent = None;
        self.stopped = false;
        loop {
            let position = link.position()?;
            let follow = locked(&self.follow).clone();
            let mount = Mount::of(&follow.settings);
            let aim = self.steer(link, &follow, mount, position)?;
            let following = (follow.settings.mode == RotatorMode::Track)
                .then(|| self.commands.borrow().as_ref().map(lead))
                .flatten();
            self.publish(RotatorStatus {
                node: self.node.clone(),
                position: Some(mount.bearing(position)),
                target: aim.map(|aim| mount.bearing(aim.target)),
                awaiting_pass: aim.is_some_and(|aim| aim.awaiting_pass),
                flipped: aim.is_some_and(|aim| aim.flipped),
                error: None,
                waiting: (follow.settings.mode == RotatorMode::Track && !follow.wired)
                    .then(|| UNWIRED.to_owned()),
                following,
            });
            if !wait(woken, POLL) {
                return Ok(());
            }
        }
    }

    fn steer(
        &mut self,
        link: &mut dyn Link,
        follow: &Follow,
        mount: Mount,
        position: SkyPoint,
    ) -> Result<Option<Aim>, LinkError> {
        let aim = match follow.settings.mode {
            RotatorMode::Stop => {
                if !self.stopped {
                    link.stop()?;
                    self.stopped = true;
                }
                self.sent = None;
                return Ok(None);
            }
            RotatorMode::Manual => Some(Aim::fixed(
                mount.reach(mount.facing(follow.settings.manual)),
            )),
            RotatorMode::Park => Some(Aim::fixed(mount.reach(mount.facing(follow.settings.park)))),
            RotatorMode::Track => self.track(follow, mount, position),
        };
        self.stopped = false;
        if let Some(aim) = aim
            && needs_move(self.sent, aim.target, follow.settings.tolerance_deg)
        {
            link.point(aim.target)?;
            self.sent = Some(aim.target);
        }
        Ok(aim)
    }

    fn track(&mut self, follow: &Follow, mount: Mount, position: SkyPoint) -> Option<Aim> {
        if !follow.wired {
            return None;
        }
        let sky = self.commands.borrow().as_ref()?.sky.clone();
        self.replan(&sky, mount, position.azimuth_deg);
        aim(&sky, self.plan.as_ref(), mount, position, unix_now() as i64)
    }

    fn replan(&mut self, sky: &SkyTrack, mount: Mount, from_deg: f64) {
        let Some(pass) = sky.next_pass else {
            self.plan = None;
            return;
        };
        if self
            .plan
            .as_ref()
            .is_some_and(|plan| plan.serves(mount, pass.max_at))
        {
            return;
        }
        self.plan = plan::plan(&sky.pass_track, pass.max_at, mount, from_deg);
    }

    fn publish(&self, status: RotatorStatus) {
        publish(&self.statuses, &self.engine, status);
    }
}

fn publish(
    statuses: &Mutex<HashMap<String, RotatorStatus>>,
    engine: &Weak<Engine>,
    status: RotatorStatus,
) {
    locked(statuses).insert(status.node.clone(), status.clone());
    if let Some(engine) = engine.upgrade() {
        engine.emit_event(ServerEvent::RotatorUpdate {
            status: Box::new(status),
        });
    }
}

pub(super) fn aim(
    track: &SkyTrack,
    plan: Option<&Plan>,
    mount: Mount,
    position: SkyPoint,
    now: i64,
) -> Option<Aim> {
    let look = track.look;
    let (sky, at, awaiting_pass) = if track.visible {
        let sky = SkyPoint {
            azimuth_deg: look.azimuth_deg,
            elevation_deg: look.elevation_deg.max(0.0),
        };
        (sky, now, false)
    } else {
        let rise = track.pass_track.first()?;
        (rise.sky(), rise.at, true)
    };
    let (target, flipped) = plan::steer(sky, at, plan, mount, position.azimuth_deg);
    Some(Aim {
        target,
        awaiting_pass,
        flipped,
    })
}

fn lead(lead: &Lead) -> RotatorLead {
    RotatorLead {
        node: lead.from.clone(),
        name: lead.sky.name.clone(),
        next_pass: lead.sky.next_pass,
    }
}

pub(super) fn needs_move(sent: Option<SkyPoint>, target: SkyPoint, tolerance_deg: f64) -> bool {
    sent.is_none_or(|sent| sent.off_by(target) >= tolerance_deg)
}

fn wait(woken: &mpsc::Receiver<()>, delay: Duration) -> bool {
    !matches!(
        woken.recv_timeout(delay),
        Err(RecvTimeoutError::Disconnected)
    )
}
