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

//! The hull writers the damage brackets wrap, as tables, and the check that
//! each is hooked (pure; the hooks are in [`super::glue`]).

#![forbid(unsafe_code)]

/// Every game function that writes `hull` where the written instance can be
/// an enemy (its own instance, a `with` target, `other` in a collision, or an
/// unresolved id). Each is bracketed.
pub const AUDIT_SITES: &[&str] = &[
    "gml_Object_oAsteroid_Collision_oEnemyBeamReflected",
    "gml_Object_oAsteroid_Collision_oEnemyBlastReflected",
    "gml_Object_oAsteroid_Collision_oEnemyProjectileReflectedObjectClone",
    "gml_Object_oBlackHole_Collision_oSolid",
    "gml_Object_oBlade_Step_2",
    "gml_Object_oBoltThrowerJawLeft_Destroy_0",
    "gml_Object_oBoltThrowerJawRight_Destroy_0",
    "gml_Object_oBoxLarge_Alarm_1",
    "gml_Object_oBoxSmall_Alarm_1",
    "gml_Object_oCelestialDrone_Step_0",
    "gml_Object_oCometShard_Collision_oSolid",
    "gml_Object_oComet_Collision_oSolid",
    "gml_Object_oConstructAlly_Alarm_4",
    "gml_Object_oConstructDrone_Alarm_0",
    "gml_Object_oConstructMine_Destroy_0",
    "gml_Object_oConstructorDrone_Alarm_1",
    "gml_Object_oConstructorDrone_Step_0",
    "gml_Object_oController_KeyPress_75",
    "gml_Object_oCosmicEgg_Collision_oSolid",
    "gml_Object_oCrucibleDrone_Step_2",
    "gml_Object_oDummy_Other_10",
    "gml_Object_oDweller_Destroy_0",
    "gml_Object_oEclipseChasis_Create_0",
    "gml_Object_oEclipseChasis_Step_0",
    "gml_Object_oEclipsePanel_Create_0",
    "gml_Object_oEclipsePanel_Step_0",
    "gml_Object_oEclipseShield_Create_0",
    "gml_Object_oEnemyHardShield_Create_0",
    "gml_Object_oEnemySegmentFin_Step_2",
    "gml_Object_oEnemySegmentFinger_Step_2",
    "gml_Object_oEnemySegment_Destroy_0",
    "gml_Object_oEnemySegment_Step_2",
    "gml_Object_oEnemySpawner_Alarm_1",
    "gml_Object_oHammerhead_Alarm_0",
    "gml_Object_oHostDrone_Step_0",
    "gml_Object_oHost_Alarm_0",
    "gml_Object_oJuggernaut_Other_10",
    "gml_Object_oMegaMine_Alarm_0",
    "gml_Object_oMegaMine_Collision_oPlayer",
    "gml_Object_oMegaMine_Collision_oShieldBastion",
    "gml_Object_oMegaMine_Destroy_0",
    "gml_Object_oMineEnemySingularity_Alarm_0",
    "gml_Object_oMineEnemy_Alarm_0",
    "gml_Object_oMineInterceptor_Alarm_0",
    "gml_Object_oMineShield_Collision_oProjectileEffect",
    "gml_Object_oMineShield_Create_0",
    "gml_Object_oPlayerConstruct_Collision_oEnemyExplosive",
    "gml_Object_oSENullWave_Collision_oSolid",
    "gml_Object_oSeraphDrone_Step_0",
    "gml_Object_oSeraphTeslaMine_Collision_oPlayer",
    "gml_Object_oSeraphTeslaMine_Collision_oPlayerSegment",
    "gml_Object_oSeraphTeslaMine_Collision_oShieldBastion",
    "gml_Object_oSeraphZoneDrone_Step_0",
    "gml_Object_oSeraph_Alarm_1",
    "gml_Object_oSeraph_Alarm_4",
    "gml_Object_oSeraph_Alarm_7",
    "gml_Object_oSnapperJawLeft_Step_0",
    "gml_Object_oSnapperJawRight_Step_0",
    "gml_Object_oSnapperTentacleBase_Step_0",
    "gml_Object_oSnapperTentacle_Step_0",
    "gml_Object_oStarEaterController_Alarm_0",
    "gml_Object_oStarEaterController_Alarm_1",
    "gml_Object_oStarEaterController_Alarm_2",
    "gml_Object_oStarEaterController_Alarm_3",
    "gml_Object_oStarEaterController_Step_0",
    "gml_Object_oStarEaterSegment_Create_0",
    "gml_Object_oStarEaterSegment_Step_0",
    "gml_Object_oStarEater_Create_0",
    "gml_Object_oStationCore_Step_0",
    "gml_Object_oStationDrone_Step_0",
    "gml_Object_oStationNode_Step_0",
    "gml_Object_oStationWall_Step_0",
    "gml_Object_oSwordController_Step_1",
    "gml_Object_oSwordObject_Collision_oEnemyExplosive",
    "gml_Object_oSwordObject_Collision_oSolid",
    "gml_Object_oTriangleMine_Alarm_0",
    "gml_Object_oTriangleMine_Collision_oPlayer",
    "gml_Object_oTriangleMine_Collision_oShieldBastion",
    "gml_Object_oVanguardMine_Alarm_0",
    "gml_Object_oWarbringerBroadside1_Step_2",
    "gml_Object_oWarbringerBroadside2_Step_2",
    "gml_Object_oWarbringerChasis_Step_2",
    "gml_Object_oWarbringerLaser_Step_2",
    "gml_Object_oWarbringerThruster1_Step_2",
    "gml_Object_oWarbringerThruster2_Step_2",
    "gml_Object_oWarbringerWing1_Step_2",
    "gml_Object_oWarbringerWing2_Step_2",
    "gml_Object_oWaves_Alarm_1",
    "gml_Script_allyBehavior",
    "gml_Script_allyGuardian",
    "gml_Script_allyWingman",
    "gml_Script_applyCommanderStats",
    "gml_Script_applyRarity",
    "gml_Script_bastionDamageSolid",
    "gml_Script_buildEnemyPart",
    "gml_Script_burstHitsSolid",
    "gml_Script_burstRetaliateHitsSolid",
    "gml_Script_dartBurn",
    "gml_Script_degenerations",
    "gml_Script_destroyConstruct",
    "gml_Script_droneProjectileHitsSolid",
    "gml_Script_dronePursuitWavy",
    "gml_Script_enemyBlastHitsSolid",
    "gml_Script_enemyBurnHitsSolid",
    "gml_Script_enemyCreateHardShield",
    "gml_Script_enemyFireProjectiles",
    "gml_Script_enemyHealingAura",
    "gml_Script_enemyInit",
    "gml_Script_enemyProjectileHitsSolid",
    "gml_Script_enemyProximityExplode",
    "gml_Script_enemyReduceDwellerHull",
    "gml_Script_fullKill@gml_Object_oSwordController_Step_1",
    "gml_Script_geminiDOTHullConstruct",
    "gml_Script_haloHitsSolid",
    "gml_Script_inheritRarity",
    "gml_Script_playerHitsSolid",
    "gml_Script_playerSegmentHitsSolid",
    "gml_Script_projectileHitsSolid",
    "gml_Script_reduceLeaderHealth",
    "gml_Script_reflectBeams",
    "gml_Script_refreshDefenses",
    "gml_Script_refreshDrones",
    "gml_Script_refreshSwordStats",
    "gml_Script_restoreRun_misc",
    "gml_Script_ricochetShotBlade",
    "gml_Script_scaleEnemyStats",
    "gml_Script_scorchingWakeHitsSolid",
    "gml_Script_segmentLeaderDamage",
    "gml_Script_setChampion",
    "gml_Script_setElite",
    "gml_Script_shootSpecialCases3",
    "gml_Script_siegeWeaponrySelfDamageConstruct",
    "gml_Script_siphonHitsSolid",
    "gml_Script_splinterShotBlade",
    "gml_Script_starEaterDamage",
    "gml_Script_swarmConstructDefensive",
    "gml_Script_terminateCull",
    "gml_Script_terminateStationOmega",
    "gml_Script_thermalLanceHitsSolid",
    "gml_Script_triggerRetribution",
    "gml_Script_venomStrikeHitsSolid",
    "gml_Script_vortexChargeHitsSolid",
    "gml_Script_vortexHitsSolid",
];

/// Status ticks (burns, corrosion, darts), run in the enemy's own Step.
///
/// The whole set: a status tick is a hull writer ([`AUDIT_SITES`]) that the
/// damaged enemy's own events run on itself between hits. Of the bracketed
/// scripts called from an object's Step, only `degenerations` (burns and
/// corrosion) and `dartBurn` (a dart lodged in the enemy) tick a status.
pub(super) const STATUS_SITES: &[&str] = &["gml_Script_degenerations", "gml_Script_dartBurn"];

/// The sites the mod could not hook, as the reason no run can be a co-op run
/// (`None`: all hooked). Each writes an enemy's hull, so without it the joining
/// player's damage is lost.
#[must_use]
pub fn lost_brackets(failed: &[String]) -> Option<String> {
    let lost: Vec<&str> = AUDIT_SITES
        .iter()
        .copied()
        .filter(|n| failed.iter().any(|f| f == n))
        .collect();
    let first = lost.first()?;
    Some(format!(
        "{} of the {} shared damage brackets could not be hooked ({first}{}): the joining player's damage through them would not reach the host",
        lost.len(),
        AUDIT_SITES.len(),
        if lost.len() > 1 { " and others" } else { "" }
    ))
}

/// The [`AUDIT_SITES`] that can change the hull of an instance other than their
/// call's own `self` and `other`. Their brackets read every `oSolid`
/// ([`super::scope`]).
pub const ELSEWHERE_SITES: &[&str] = &[
    "gml_Object_oBoltThrowerJawLeft_Destroy_0",
    "gml_Object_oBoltThrowerJawRight_Destroy_0",
    "gml_Object_oCometShard_Collision_oSolid",
    "gml_Object_oComet_Collision_oSolid",
    "gml_Object_oConstructAlly_Alarm_4",
    "gml_Object_oConstructDrone_Alarm_0",
    "gml_Object_oConstructMine_Destroy_0",
    "gml_Object_oConstructorDrone_Alarm_1",
    "gml_Object_oController_KeyPress_75",
    "gml_Object_oCosmicEgg_Collision_oSolid",
    "gml_Object_oDweller_Destroy_0",
    "gml_Object_oEclipseChasis_Step_0",
    "gml_Object_oEnemySegment_Destroy_0",
    "gml_Object_oEnemySpawner_Alarm_1",
    "gml_Object_oHost_Alarm_0",
    "gml_Object_oMegaMine_Destroy_0",
    "gml_Object_oSeraph_Alarm_1",
    "gml_Object_oSeraph_Alarm_4",
    "gml_Object_oSeraph_Alarm_7",
    "gml_Object_oStarEaterController_Alarm_0",
    "gml_Object_oStarEaterController_Alarm_1",
    "gml_Object_oStarEaterController_Alarm_2",
    "gml_Object_oStarEaterController_Alarm_3",
    "gml_Object_oStarEaterController_Step_0",
    "gml_Object_oStarEaterSegment_Step_0",
    "gml_Object_oStationCore_Step_0",
    "gml_Object_oSwordController_Step_1",
    "gml_Object_oWaves_Alarm_1",
    "gml_Script_bastionDamageSolid",
    "gml_Script_buildEnemyPart",
    "gml_Script_dartBurn",
    "gml_Script_destroyConstruct",
    "gml_Script_enemyCreateHardShield",
    "gml_Script_enemyFireProjectiles",
    "gml_Script_enemyHealingAura",
    "gml_Script_enemyReduceDwellerHull",
    "gml_Script_fullKill@gml_Object_oSwordController_Step_1",
    "gml_Script_haloHitsSolid",
    "gml_Script_playerHitsSolid",
    "gml_Script_playerSegmentHitsSolid",
    "gml_Script_reduceLeaderHealth",
    "gml_Script_reflectBeams",
    "gml_Script_refreshDrones",
    "gml_Script_restoreRun_misc",
    "gml_Script_ricochetShotBlade",
    "gml_Script_segmentLeaderDamage",
    "gml_Script_siphonHitsSolid",
    "gml_Script_splinterShotBlade",
    "gml_Script_starEaterDamage",
    "gml_Script_terminateCull",
    "gml_Script_terminateStationOmega",
    "gml_Script_triggerRetribution",
];
