// MIT License
//
// Copyright © 2026 Yume-13
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! One exemplar of every [`Message`] variant and enum form, retired ones
//! included, for tests and the `test-support` feature.

use crate::msg::{
    AckEntry, AreaCenter, AreaState, CoverState, DailyPick, DamageAck, DamageEntry, DamageReport,
    DespawnCause, EnemySnapshot, EnemySnapshotFine, EnemySpawn, EnemyState, FineState, Hello,
    HullOver, InstanceStateIx, LitItem, LitStates, LureState, Message, OnDeathMsg, PeerId,
    PlayerLook, PlayerLookFrame, PlayerState, ReportDigest, ReportInfo, ReportMark, ReportTransfer,
    RulesState, SingularityEntry, SpawnMarker, StartStep, StateNames, StateValue, WorldCall,
    WorldView,
};

/// A test enemy, its fields made from `i`.
#[must_use]
pub fn enemy(i: u16) -> EnemyState {
    EnemyState {
        seg: 0,
        net_id: i,
        x: f32::from(i) * 3.25 - 100.0,
        y: 540.5,
        angle: f32::from(i % 360),
        hull_frac: 0.5,
        target: if i.is_multiple_of(2) {
            Some(PeerId(1))
        } else {
            None
        },
    }
}

/// One of every message variant and enum form.
#[must_use]
#[allow(clippy::too_many_lines)] // one entry per message type
pub fn all_messages() -> Vec<Message> {
    let p = PeerId(1);
    vec![
        Message::Asleep {
            net_id: 7,
            asleep: true,
        },
        Message::WorldInputs(WorldView {
            time_ms: 5,
            names: 9,
            values: vec![0.25],
        }),
        Message::ScoreState {
            score: 12_480.0,
            verifier: 7.0,
            modulus: 13.0,
            boss_kills: 3.0,
            star_eater_kills: 1.0,
        },
        Message::AreaState(AreaState {
            peer: p,
            time_ms: 11,
            names: 0x1234,
            values: vec![6.0, 1.0, 0.35],
            centers: vec![
                AreaCenter {
                    dx: 0.0,
                    dy: 0.0,
                    turret: false,
                    kind: 0,
                    scale: 0.0,
                },
                AreaCenter {
                    dx: -40.5,
                    dy: 12.0,
                    turret: true,
                    kind: 1,
                    scale: 0.75,
                },
            ],
            part: 1,
            parts: 3,
        }),
        Message::ShotFire(crate::shots::ShotFire {
            shots: vec![crate::shots::FiredShot {
                id: 70_000,
                object: 762,
                time_ms: 12_345,
                vars: vec![(3, StateValue::Whole(5)), (4, StateValue::Instance(9))],
                builtins: vec![(9, StateValue::Real(100.25))],
                alarms: vec![(0, 12)],
                target: Some(PeerId(1)),
                steer: crate::shots::steer::PLAYER,
                places: vec![(4, 402, 100.5, -20.0)],
                place_fills: vec![(0, 7, StateValue::Real(55.0))],
                replaces: true,
                links: vec![(5, 70_001)],
            }],
        }),
        Message::ShotGone(crate::shots::ShotGone {
            ends: vec![crate::shots::ShotEnd {
                id: 70_000,
                time_ms: 12_400,
                cause: crate::shots::cause::PLAYER,
            }],
        }),
        Message::ShotState(crate::shots::ShotState {
            id: 70_000,
            time_ms: 12_500,
            vars: vec![(3, StateValue::Real32(2.5))],
            builtins: Vec::new(),
            alarms: Vec::new(),
        }),
        Message::ShotSteer(crate::shots::ShotSteer {
            changes: vec![crate::shots::SteerChange {
                id: 70_000,
                time_ms: 12_600,
                steer: crate::shots::steer::WORLD,
            }],
        }),
        Message::SingularityEntered(SingularityEntry {
            by: PeerId(1),
            x: 1200.5,
            y: -40.25,
            hull: 0.162,
            shield: 0.5,
            time_ms: 172_500,
        }),
        Message::SingularityCatch(SingularityEntry {
            by: PeerId::HOST,
            x: 10.0,
            y: 20.0,
            hull: 1.0,
            shield: 0.162,
            time_ms: 4,
        }),
        Message::CoverState(CoverState {
            peer: PeerId(1),
            shield_up: true,
            shielded_drones: false,
            arc_barrier: true,
        }),
        Message::LureState(LureState {
            peer: PeerId(1),
            decoy_signal: true,
            cloaked: false,
            tactical_beacon: false,
        }),
        Message::LitStates(LitStates {
            time_ms: 12_800,
            items: vec![LitItem {
                net_id: 311,
                red: 1000,
                white: 250,
                flash: true,
            }],
        }),
        Message::AimThings(crate::shots::AimThings {
            changes: vec![crate::shots::AimChange {
                subject: crate::shots::AimSubject::Enemy(41),
                time_ms: 12_700,
                thing: Some(crate::shots::ThingRef {
                    owner: PeerId(0),
                    key: 513,
                }),
            }],
        }),
        Message::SessionSettings {
            health_mult: 1.8,
            damage_mult: 1.0,
            plays_on_s: 15.0,
            respawn_s: 45.0,
        },
        Message::RunLeft { peer: p },
        Message::RunRules {
            start: true,
            mods: 0b0000_0100_0010,
            daily: Some(DailyPick {
                choice: 7,
                modifier: 3,
                modifier2: -1,
                name: "Boss Rush".into(),
            }),
            on_loadout: true,
        },
        Message::RunRules {
            start: false,
            mods: 0,
            daily: None,
            on_loadout: false,
        },
        Message::PickupShared {
            orb_id: 513,
            kind: 8,
            by: p,
        },
        Message::OnDeath(OnDeathMsg::Has { peer: p, parts: 3 }),
        Message::OnDeath(OnDeathMsg::Given {
            net_id: 65_000,
            by: p,
            part: 1,
            argc: 4,
            args: [12.0, -0.025, 0.25, 8.0],
        }),
        Message::Ready { ready: true },
        Message::Ready { ready: false },
        Message::StartCount {
            round: 7,
            step: StartStep::Begin,
        },
        Message::StartCount {
            round: 65_535,
            step: StartStep::Ack,
        },
        Message::RulesState(RulesState {
            peer: p,
            seq: 70_000,
            ack: 69_999,
            link: 65_000,
            echo: 3,
            flags: RulesState::HOLD | RulesState::DOWN,
            holders: 3,
            round: 4,
            done: 1,
            chosen: 4,
            released: 3,
            downs: vec![(p, 12_000), (PeerId::HOST, 0)],
        }),
        Message::MirrorLeaders(crate::mirror::MirrorLeaders {
            peer: p,
            leaders: vec![crate::mirror::MirrorLeader::new(3, Some(9), 1.5, -2.0)],
            time_ms: 77,
        }),
        Message::WorldView(WorldView {
            time_ms: 9,
            names: 0xABCD,
            values: vec![1.25, -1.0, 16_777_215.0],
        }),
        Message::WorldCall(WorldCall {
            time_ms: 9,
            script: "gml_Script_changeColors".into(),
            args: vec![
                StateValue::Real(3.0),
                StateValue::Bool(true),
                StateValue::Undefined,
            ],
        }),
        Message::PlayerLookFrame(PlayerLookFrame {
            peer: p,
            time_ms: 7,
            xscale: 1.0,
            yscale: 1.0,
            blend: 0xFF_FFFF,
            alpha: 64,
        }),
        Message::Hello(Hello {
            mod_version: 3,
            build: "1.2.38.4".into(),
            name: "Sam".into(),
        }),
        Message::Welcome { peer: p, peers: 2 },
        Message::PlayerState(PlayerState {
            seg: 0,
            peer: p,
            time_ms: 99_999,
            x: 1.5,
            y: -2.25,
            vx: 100.0,
            vy: -3.0,
            angle: 271.0,
            sprite: 512,
            frame: 3,
            firing: true,
            hull: 77.5,
            downed: false,
        }),
        Message::EnemySnapshot(EnemySnapshot {
            time_ms: 1234,
            part: 1,
            parts: 2,
            enemies: (0..5).map(|i| enemy(i).quantized()).collect(),
        }),
        Message::Despawn {
            net_id: 7,
            cause: DespawnCause::Killed { by: Some(p) },
        },
        Message::Despawn {
            net_id: 8,
            cause: DespawnCause::Removed,
        },
        Message::Damage {
            net_id: 7,
            amount: 12.5,
            by: p,
        },
        Message::OrbSpawn {
            orb_id: 3,
            kind: 1,
            x: 5.0,
            y: 6.0,
            value: 2.0,
            hs: 1.5,
            vs: -0.5,
            life: 600.0,
            held: 0.0,
            scatter: 2.0,
        },
        Message::OrbCollect { orb_id: 3, peer: p },
        Message::DamageReport(DamageReport {
            by: p,
            entries: vec![
                DamageEntry {
                    net_id: 7,
                    total: 120.5,
                    claim: 0,
                },
                DamageEntry {
                    net_id: 900,
                    total: 3.0,
                    claim: 2,
                },
            ],
        }),
        Message::DamageAck(DamageAck {
            peer: p,
            frame: 77,
            entries: vec![AckEntry {
                net_id: 7,
                applied: 100.0,
                hull: 20.5,
                judged: 1,
            }],
        }),
        Message::KillRefused {
            net_id: 900,
            peer: p,
            hull: 4.0,
            claim: 2,
        },
        Message::XpState {
            xp: 1234.5,
            level: 9,
        },
        Message::Pause { by: p },
        Message::Unpause { by: p },
        Message::UpgradeOpen { round: 4 },
        Message::UpgradeDone {
            peer: p,
            round: 4,
            count: true,
        },
        Message::Downed {
            peer: p,
            respawn_ms: 45_000,
        },
        Message::Respawned { peer: p },
        Message::WaveState {
            wave: 12,
            next_wave_ms: 20_000,
        },
        Message::RunStart {
            peer: p,
            mode: 0xABCD,
        },
        Message::Go { start_ms: 777 },
        Message::RunRefused { peer: p },
        Message::PlayerLook(PlayerLook {
            peer: p,
            xscale: 1.25,
            yscale: -1.0,
            blend: 0x00FF_FFFF,
            alpha: 0.5,
            visible: true,
            cloaked: false,
            hull_max: 120.0,
        }),
        Message::EnemySpawn(EnemySpawn {
            net_id: 65_535,
            object: 0x325,
            x: -12.5,
            y: 4000.25,
            angle: 359.5,
            hull: 30.0,
            hull_max: 45.0,
            flags: EnemySpawn::DEPENDENCY,
        }),
        Message::WorldResync { enemies: 140 },
        Message::PlayerColor {
            peer: p,
            color: Some(0x00DC_3CFF),
        },
        Message::PlayerColor {
            peer: PeerId::HOST,
            color: None,
        },
        Message::EnemyLook {
            net_id: 900,
            image_index: 3.0,
        },
        Message::SpawnMarker(SpawnMarker {
            kind: SpawnMarker::PORTAL,
            x: -65.0,
            y: 1300.5,
            scale: 0.75,
            object: 0x325,
            rarity: 1.0,
        }),
        Message::GameOver,
        Message::Retired4,
        Message::Retired27,
        Message::Retired28,
        Message::Retired64,
        Message::StateNames(StateNames {
            object: 762,
            base: 4,
            names: vec!["hp".into(), "target".into()],
        }),
        Message::InstanceStateIx(InstanceStateIx {
            net_id: 65_000,
            object: 762,
            seq: 3,
            part: 1,
            parts: 2,
            vars: vec![
                (4, StateValue::Real(1.5)),
                (5, StateValue::Instance(9)),
                (6, StateValue::Str("on".into())),
            ],
            builtins: vec![(2, StateValue::Real(30.0))],
            alarms: vec![(1, 40)],
        }),
        // Values the fine encoding holds exactly.
        Message::EnemySnapshotFine(EnemySnapshotFine {
            time_ms: 4321,
            part: 0,
            parts: 1,
            enemies: vec![FineState(EnemyState {
                seg: 2,
                net_id: 311,
                x: -100.25,
                y: 540.5,
                angle: 180.0,
                hull_frac: 1.0,
                target: Some(p),
            })],
            over: vec![HullOver {
                net_id: 311,
                hull_frac: 1.5,
            }],
        }),
        Message::MirrorFrame(crate::mirror::MirrorFrame {
            peer: p,
            time_ms: 88,
            part: 0,
            parts: 1,
            entries: vec![crate::mirror::MirrorEntry {
                key: 12,
                x: -300,
                y: 450,
                angle: 9000,
                frame: 3,
                xscale: 100,
                yscale: -100,
                alpha: 200,
                seg: 1,
            }],
            leaders: vec![crate::mirror::MirrorLeader::new(12, None, 0.5, 0.25)],
            sounds: Some(crate::mirror::FrameSounds {
                deaf: true,
                own: crate::mirror::SoundList {
                    seq: 9,
                    shots: vec![crate::mirror::FrameSound {
                        asset: 77,
                        gain: crate::mirror::GAIN_ONE,
                        pitch: 60,
                    }],
                    loops: Some(Vec::new()),
                },
                world: crate::mirror::SoundList::default(),
                music: Some(crate::mirror::MusicMarks {
                    newest: 2,
                    start_track: 41,
                    start_fade: Some((1, 500)),
                    ..crate::mirror::MusicMarks::default()
                }),
            }),
        }),
        Message::MirrorLooks(crate::mirror::MirrorLooks {
            peer: p,
            looks: vec![crate::mirror::MirrorLook {
                key: 12,
                object: 700,
                sprite: 1500,
                depth: -10,
                blend: 0x00FF_FFFF,
                visible: true,
            }],
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Drawn {
            peer: p,
            objects: vec![(762, 700)],
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Names {
            peer: p,
            object: 700,
            safe: true,
            names: vec!["trail".into()],
            settled: false,
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Vars {
            peer: p,
            part: 0,
            time_ms: 90,
            keys: vec![crate::mirror::KeyVars::whole(
                12,
                vec![(0, StateValue::Real(2.5))],
                vec![crate::mirror::ArrayDelta {
                    slot: 1,
                    from_hash: 7,
                    len: 3,
                    drop: 1,
                    patches: vec![(0, StateValue::Real(1.0))],
                    tail: vec![StateValue::Real(4.0)],
                }],
            )],
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Reads {
            peer: p,
            vals: vec![("oPowers.constructNearby".into(), StateValue::Bool(true))],
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Ticks {
            peer: p,
            part: 1,
            time_ms: 91,
            keys: vec![(
                16,
                crate::mirror::KeyVars::whole(12, vec![(0, StateValue::Real(3.0))], Vec::new()),
            )],
        }),
        Message::MirrorDraw(crate::mirror::MirrorDraw::Edits {
            peer: p,
            part: 2,
            time_ms: 92,
            keys: vec![(
                16,
                crate::mirror::KeyVars::whole(
                    12,
                    vec![(0, StateValue::Real(3.5))],
                    vec![crate::mirror_vars::ArrayEdit {
                        slot: 1,
                        check: 9,
                        len: 4,
                        drop: 0,
                        head: vec![StateValue::Real(0.5)],
                        patches: vec![(2, StateValue::Real(1.25))],
                        tail: Vec::new(),
                    }],
                ),
            )],
        }),
        Message::Status(crate::status::StatusMsg::Report {
            by: p,
            entries: vec![crate::status::StatusEntry {
                net_id: 7,
                seq: 3,
                push_x: 1.5,
                slow: 0.25,
                ..crate::status::StatusEntry::default()
            }],
        }),
        Message::Status(crate::status::StatusMsg::Ack {
            peer: p,
            frame: 120,
            entries: vec![crate::status::StatusAckEntry {
                net_id: 7,
                seq: 3,
                flashes: 2,
                ..crate::status::StatusAckEntry::default()
            }],
        }),
        Message::ReportInfo(ReportInfo {
            peer: p,
            kind: 1,
            text: "1.2.38.4".into(),
        }),
        Message::ReportMark(ReportMark {
            peer: p,
            id: 3,
            kind: 2,
            time_ms: 60_000,
            note: "jump".into(),
        }),
        Message::ReportDigest(ReportDigest {
            peer: p,
            time_ms: 61_000,
            flags: 1,
            wave: 150,
            enemies: 42,
            ids_hash: 0xDEAD_BEEF,
            frame_max_ms: 35,
        }),
        Message::ReportTransfer(ReportTransfer::Offer {
            file: 1,
            epoch: 2,
            name: "file-1.bin".into(),
            len: 4096,
        }),
        Message::ReportTransfer(ReportTransfer::Have {
            file: 1,
            epoch: 2,
            have: 1024,
        }),
        Message::ReportTransfer(ReportTransfer::Chunk {
            file: 1,
            epoch: 2,
            offset: 1024,
            raw_len: 6,
            data: vec![1, 2, 3],
        }),
        Message::ReportTransfer(ReportTransfer::Request),
        Message::UpgradeChoosing { peer: p, round: 3 },
    ]
}
