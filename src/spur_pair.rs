use super::{check_bore, gear, int, length, num, sketch_profile_at, Common, Failure, Host};
use gear::{Mods, SpurGear};
use serde_json::{json, Value};
use std::f64::consts::PI;

pub(super) fn build_pair(
    host: &mut dyn Host,
    params: &Value,
    common: &Common,
) -> Result<Value, Failure> {
    let module = num(params, "module", 2.0)?;
    let angle = num(params, "pressure_angle", 20.0)?;
    let backlash = num(params, "backlash", 0.1)?;
    let driver = SpurGear {
        teeth: int(params, "teeth", 20)?,
        module,
        pressure_angle: angle,
        helix_angle: 0.0,
        backlash: backlash / 2.0,
        flank_points: common.flank_points,
        mods: Mods::default(),
    };
    let driven = SpurGear {
        teeth: int(params, "mate_teeth", 40)?,
        ..driver.clone()
    };
    let mut result = json!({"warnings": []});
    let mut members = Vec::with_capacity(2);
    for (gear, role, tooth_field, bore_field, width_field) in [
        (&driver, "Ведущее", "teeth", "bore", "thickness"),
        (
            &driven,
            "Ведомое",
            "mate_teeth",
            "mate_bore",
            "mate_thickness",
        ),
    ] {
        let copies = if host.checking_fields() {
            1
        } else {
            gear.teeth
        };
        let points = gear.profile_copies(copies).map_err(|(field, reason)| match field {
            "teeth" => Failure::Input(tooth_field, format!("{role} колесо. {reason}")),
            "backlash" => Failure::Input(field, format!("Суммарный боковой зазор должен быть от нуля до {} мм (верхняя граница исключена).", 2.0 * module)),
            _ => Failure::Input(field, reason),
        })?;
        let bore = num(params, bore_field, 0.0)?;
        let width = length(params, width_field, 10.0)?;
        check_bore(bore, gear.circles().root).map_err(|failure| match failure {
            Failure::Input(_, reason) => {
                Failure::Input(bore_field, format!("{role} колесо. {reason}"))
            }
            other => other,
        })?;
        if f64::from(gear.teeth) < gear.min_teeth_without_undercut() {
            result["warnings"]
                .as_array_mut()
                .unwrap()
                .push(json!(format!(
                "{role} колесо, {} зубьев. Возможно подрезание при нарезании стандартной рейкой.",
                gear.teeth
            )));
            result["warning_field"] = json!(tooth_field);
        }
        members.push((format!("{role} z{}", gear.teeth), points, bore, width));
    }

    let first = driver.circles();
    let second = driven.circles();
    let distance = first.pitch + second.pitch;
    let tangent = distance * angle.to_radians().sin();
    let to_tip = |c: &gear::Circles| (c.tip.powi(2) - c.base.powi(2)).sqrt();
    let to_root = |c: &gear::Circles| (c.root.powi(2) - c.base.powi(2)).max(0.0).sqrt();
    // The tip of each member must meet the usable involute on the other member.
    for (tip, mate, field, role) in [
        (&second, &first, "teeth", "ведущего"),
        (&first, &second, "mate_teeth", "ведомого"),
    ] {
        if tangent - to_tip(tip) < to_root(mate) - 1e-10 {
            return Err(Failure::Input(field, format!(
                "Вершина сопряжённого зуба заходит ниже рабочей эвольвенты {role} колеса. Увеличьте число его зубьев или угол профиля пары."
            )));
        }
    }
    let contact_ratio =
        (to_tip(&first) + to_tip(&second) - tangent) / (PI * module * angle.to_radians().cos());
    if contact_ratio < 1.0 {
        return Err(Failure::Input("pressure_angle", "Коэффициент перекрытия меньше единицы. Измените угол профиля или числа зубьев для непрерывного зацепления.".into()));
    }
    result["centre_distance_mm"] = json!(distance);
    result["pitch_diameter_mm"] = json!(2.0 * first.pitch);
    result["mate_pitch_diameter_mm"] = json!(2.0 * second.pitch);
    result["base_diameter_mm"] = json!(2.0 * first.base);
    result["mate_base_diameter_mm"] = json!(2.0 * second.base);
    result["tip_diameter_mm"] = json!(2.0 * first.tip);
    result["mate_tip_diameter_mm"] = json!(2.0 * second.tip);
    result["root_diameter_mm"] = json!(2.0 * first.root);
    result["mate_root_diameter_mm"] = json!(2.0 * second.root);
    result["ratio"] = json!(f64::from(driven.teeth) / f64::from(driver.teeth));
    result["contact_ratio"] = json!(contact_ratio);
    if host.checking_fields() {
        return Ok(result);
    }

    // The driver has a tooth centred on +X. Put a tooth space of the driven gear on -X.
    let phase = PI - PI / f64::from(driven.teeth);
    let poses = [(0.0, [0.0, 0.0]), (phase, [distance, 0.0])];
    for ((name, points, bore, width), (rotation, centre)) in members.into_iter().zip(poses) {
        let (placed, _) = gear::place(points, rotation, centre);
        sketch_profile_at(host, common.plane, 0.0, &name, &placed, bore, centre)?;
        host.run(
            "solid.extrude",
            json!({"distance": width, "operation": "new", "body_name": name}),
        )?;
    }
    Ok(result)
}
