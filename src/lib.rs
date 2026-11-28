//! SolidCraft gear plugin: spur, helical, herringbone, straight bevel and worm gears, plus a
//! wheel to mate with a worm. Each entry computes a tooth profile and builds it with native
//! sketches, extrudes and sweeps, so the result is an ordinary editable feature.

pub mod gear;
mod spur_pair;

use gear::{BevelGear, CycloidalDrive, CycloidalGear, Hypoid, InternalGear, Mods, Planetary, Rack, SpurGear, Worm};
use serde_json::{json, Value};
use std::f64::consts::PI;

/// A failure reported back to the host, mirroring the WIT `plugin-error` cases we use.
#[derive(Debug)]
pub enum Failure {
    Input(&'static str, String),
    #[cfg(target_arch = "wasm32")]
    Host(component::craft::plugin::types::PluginError),
    Cancelled,
}

/// The host calls the plugin needs. Lets `build` run in native tests with a fake host.
pub trait Host {
    fn checking_fields(&self) -> bool { false }
    fn run(&mut self, command: &str, args: Value) -> Result<Value, Failure>;
    fn progress(&mut self, fraction: f32, message: &str);
    fn cancelled(&mut self) -> bool;
}

// Queue preview geometry until the complete parameter set has passed validation.
// Some compound gears validate the second wheel after preparing the first.
#[cfg(any(target_arch = "wasm32", test))]
struct PreviewPlan<'a> {
    host: &'a mut dyn Host,
    commands: Vec<(String, Value)>,
}

#[cfg(any(target_arch = "wasm32", test))]
impl Host for PreviewPlan<'_> {
    fn run(&mut self, command: &str, args: Value) -> Result<Value, Failure> {
        if command == "component.list" { return self.host.run(command, args); }
        self.commands.push((command.to_owned(), args));
        Ok(Value::Null)
    }
    fn progress(&mut self, _: f32, _: &str) {}
    fn cancelled(&mut self) -> bool { self.host.cancelled() }
}

#[cfg(any(target_arch = "wasm32", test))]
fn build_for_host(host: &mut dyn Host, kind: Kind, params: &Value) -> Result<Value, Failure> {
    if host.run("plugin.preview", json!({}))?["preview"] != true {
        return build(host, kind, params);
    }
    let mut plan = PreviewPlan { host, commands: Vec::new() };
    let result = match build(&mut plan, kind, params) {
        Ok(result) => result,
        // The dialog hook owns parameter feedback. A failed preview also makes the
        // host insert a multiline error banner while the numeric editor has focus.
        Err(Failure::Input(_, _)) => return Ok(json!({})),
        Err(other) => return Err(other),
    };
    for (command, mut args) in plan.commands {
        if plan.host.cancelled() { return Err(Failure::Cancelled); }
        // These sweeps meet on a common end face. The scratch scene can display the
        // same exterior without computing the expensive union on each mouse edit.
        if kind == Kind::Herringbone && command == "solid.sweep" && args["operation"] == "join" {
            args["operation"] = json!("new");
            args["body_name"] = args["sketch"].clone();
            args.as_object_mut().unwrap().remove("targets");
        }
        plan.host.run(&command, args)?;
    }
    Ok(result)
}

#[cfg(any(target_arch = "wasm32", test))]
include!(concat!(env!("OUT_DIR"), "/field_help.rs"));

#[cfg(any(target_arch = "wasm32", test))]
fn input_message(entry: &str, field: &str, reason: String) -> String {
    let Some((title, _)) = field_help(entry, field) else { return reason };
    let label = title.split(" (").next().unwrap_or(title);
    if reason.starts_with(label) { reason } else { format!("{label}. {reason}") }
}

#[cfg(any(target_arch = "wasm32", test))]
fn dialog_status(entry: &str, params: &Value) -> Value {
    struct Check;
    impl Host for Check {
        fn checking_fields(&self) -> bool { true }
        fn run(&mut self, _: &str, _: Value) -> Result<Value, Failure> { Ok(Value::Null) }
        fn progress(&mut self, _: f32, _: &str) {}
        fn cancelled(&mut self) -> bool { false }
    }
    let Some(kind) = Kind::from_entry(entry) else { return json!({}); };
    let calculation = build(&mut Check, kind, params);
    let invalid = calculation.is_err();
    let data = calculation.as_ref().ok();
    let mut patch = json!({});
    if matches!(kind, Kind::Spur | Kind::Helical | Kind::Herringbone) {
        let mode = params["dimension_mode"].as_str().unwrap_or("module");
        let by_diameter = mode == "diameter";
        patch["pitch_input"] = json!({"visible": by_diameter});
        patch["module"] = json!({"visible": !by_diameter});
        if kind == Kind::Spur {
            let by_pins = mode == "pins";
            for key in ["roller_diameter", "over_rollers"] {
                patch[key] = json!({"visible": by_pins});
            }
            patch["profile_shift"] = json!({"visible": !by_pins});
        }
    }
    if kind == Kind::Worm {
        patch["flank_points"] = json!({"visible": false});
    }
    for key in calculated_fields(entry) {
        let number = data.and_then(|v| key.split("__").try_fold(v, |obj, part| obj.get(part))).and_then(Value::as_f64);
        let value = number
            .map(|v| round(v).to_string().replace('.', ",")).unwrap_or_else(|| "—".into());
        patch[format!("calc_{key}")] = json!({"value": value, "enabled": false, "visible": invalid || number.is_some()});
    }
    // An unrelated input error must not replace a numeric editor with an empty optional field.
    if let Ok(module) = num(params, "module", 2.0) {
        if let Some((key, size)) = default_size(kind, module) {
            if params.get(key).is_none_or(Value::is_null) && size.is_finite() && size > 0.0 {
                patch[key] = json!({"default": size});
            }
        }
    }
    let message = match calculation {
        Ok(result) => result["warnings"].as_array().into_iter().flatten()
            .filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        Err(Failure::Input(field, reason)) => input_message(entry, field, reason),
        Err(_) => "Проверка прервана".into(),
    };
    let (caption, hint) = if message.is_empty() {
        ("Нет замечаний", "Для текущих параметров замечаний нет.")
    } else if invalid {
        ("Ошибка ввода", message.as_str())
    } else {
        ("Внимание", message.as_str())
    };
    patch["notice"] = json!({"visible": true, "enabled": true, "value": caption, "hint": hint});
    patch
}

const WORM_PITCH_COUNT: f64 = 6.0;
const RACK_BACK_MODULES: f64 = 2.5;
const RIM_MODULES: f64 = 3.0;

#[cfg(any(target_arch = "wasm32", test))]
fn default_size(kind: Kind, module: f64) -> Option<(&'static str, f64)> {
    match kind {
        Kind::Worm => Some(("length", WORM_PITCH_COUNT * PI * module)),
        Kind::Rack => Some(("back", RACK_BACK_MODULES * module)),
        Kind::Internal | Kind::Planetary => Some(("rim", RIM_MODULES * module)),
        _ => None,
    }
}

fn num(params: &Value, key: &'static str, default: f64) -> Result<f64, Failure> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| Failure::Input(key, "Введите число".into())),
    }
}

fn int(params: &Value, key: &'static str, default: u32) -> Result<u32, Failure> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .ok_or_else(|| Failure::Input(key, "Введите целое неотрицательное число".into())),
    }
}

/// The plugin's entries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Spur,
    SpurPair,
    Helical,
    Herringbone,
    Bevel,
    Worm,
    WormWheel,
    Rack,
    Hypoid,
    Internal,
    Planetary,
    Cycloidal,
    CycloidalDrive,
}

impl Kind {
    pub fn from_entry(entry: &str) -> Option<Kind> {
        match entry {
            "spur" => Some(Kind::Spur),
            "spur-pair" => Some(Kind::SpurPair),
            "helical" => Some(Kind::Helical),
            "herringbone" => Some(Kind::Herringbone),
            "bevel" => Some(Kind::Bevel),
            "worm" => Some(Kind::Worm),
            "worm-wheel" => Some(Kind::WormWheel),
            "rack" => Some(Kind::Rack),
            "hypoid" => Some(Kind::Hypoid),
            "internal" => Some(Kind::Internal),
            "planetary" => Some(Kind::Planetary),
            "cycloidal" => Some(Kind::Cycloidal),
            "cycloidal-drive" => Some(Kind::CycloidalDrive),
            _ => None,
        }
    }
}

/// Where the point `d` mm along `plane`'s normal from the origin lies in the path sketch, and
/// which plane that sketch is on. Sketch axes: XY → (+X, +Y), XZ → (+X, -Z), YZ → (+Y, +Z).
fn path_plane(plane: &str) -> &'static str {
    match plane {
        "XY" => "XZ",
        _ => "XY",
    }
}

fn axis_point(plane: &str, d: f64) -> Value {
    let d = round(d);
    match plane {
        "XZ" => json!([0.0, d]), // normal +Y = XY sketch +y
        "YZ" => json!([d, 0.0]), // normal +X = XY sketch +x
        _ => json!([0.0, -d]),   // normal +Z = XZ sketch -y
    }
}

/// The inputs every entry shares.
struct Common {
    plane: &'static str,
    bore: f64,
    backlash: f64,
    flank_points: u32,
}

fn common(params: &Value) -> Result<Common, Failure> {
    let plane = match params.get("plane").and_then(Value::as_str).unwrap_or("XY") {
        "XY" => "XY",
        "XZ" => "XZ",
        "YZ" => "YZ",
        _ => return Err(Failure::Input("plane", "Выберите плоскость XY, XZ или YZ".into())),
    };
    Ok(Common {
        plane,
        bore: num(params, "bore", 0.0)?,
        backlash: num(params, "backlash", 0.0)?,
        flank_points: int(params, "flank_points", 8)?,
    })
}

fn length(params: &Value, key: &'static str, default: f64) -> Result<f64, Failure> {
    let v = num(params, key, default)?;
    if v > 0.0 && v <= 10_000.0 {
        Ok(v)
    } else {
        Err(Failure::Input(key, "Значение должно быть больше нуля и не превышать 10 000 мм".into()))
    }
}

/// True for right hand.
fn hand(params: &Value) -> Result<bool, Failure> {
    match params.get("hand").and_then(Value::as_str).unwrap_or("right") {
        "right" => Ok(true),
        "left" => Ok(false),
        _ => Err(Failure::Input("hand", "Выберите правое или левое направление".into())),
    }
}

fn check_bore(bore: f64, root_radius: f64) -> Result<(), Failure> {
    let max = 2.0 * root_radius * 0.9;
    if bore < 0.0 || bore >= max {
        return Err(Failure::Input("bore", format!("Введите 0 для построения без отверстия или диаметр меньше {max:.3} мм")));
    }
    Ok(())
}

fn profile_err((f, r): (&'static str, String)) -> Failure {
    Failure::Input(f, r)
}

/// Sketch a closed profile (and optional bore at the origin) on `plane`, `offset` mm along its normal.
fn sketch_profile(host: &mut dyn Host, plane: &str, offset: f64, name: &str, pts: &[[f64; 2]], bore: f64) -> Result<(), Failure> {
    sketch_profile_at(host, plane, offset, name, pts, bore, [0.0, 0.0])
}

fn sketch_profile_at(
    host: &mut dyn Host,
    plane: &str,
    offset: f64,
    name: &str,
    pts: &[[f64; 2]],
    bore: f64,
    centre: [f64; 2],
) -> Result<(), Failure> {
    if host.checking_fields() { return Ok(()); }
    let mut args = json!({"plane": plane, "name": name});
    if offset != 0.0 {
        args["offset"] = json!(round(offset));
    }
    host.run("sketch.create", args)?;
    let pts: Vec<Value> = pts.iter().map(|p| json!([round(p[0]), round(p[1])])).collect();
    host.run("sketch.line", json!({"points": pts, "closed": true}))?;
    if bore > 0.0 {
        host.run("sketch.circle.center", json!({"center": [round(centre[0]), round(centre[1])], "diameter": bore}))?;
    }
    host.run("sketch.finish", json!({}))?;
    if host.cancelled() {
        return Err(Failure::Cancelled);
    }
    Ok(())
}

/// One sketch of straight path segments along the axis, each from `a` to `b` mm, named `id`.
fn sketch_axis(host: &mut dyn Host, plane: &str, name: &str, segments: &[(String, f64, f64)]) -> Result<(), Failure> {
    host.run("sketch.create", json!({"plane": path_plane(plane), "name": name}))?;
    for (id, a, b) in segments {
        host.run("sketch.line", json!({"points": [axis_point(plane, *a), axis_point(plane, *b)], "ids": [id]}))?;
    }
    host.run("sketch.finish", json!({}))?;
    Ok(())
}

/// Sweep `sketch` along `path` of `path_sketch`. The first sweep makes the body; later ones join it.
fn sweep(host: &mut dyn Host, sketch: &str, path_sketch: &str, path: &str, body: &str, first: bool, extra: Value) -> Result<(), Failure> {
    let mut args = json!({"sketch": sketch, "path_sketch": path_sketch, "path": [path], "body_name": body});
    if first {
        args["operation"] = json!("new");
    } else {
        args["operation"] = json!("join");
        args["targets"] = json!([body]);
    }
    if let (Some(a), Some(e)) = (args.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            a.insert(k.clone(), v.clone());
        }
    }
    host.run("solid.sweep", args)?;
    Ok(())
}

fn deg(x: f64) -> String {
    format!("{x:.6} deg")
}

/// Tooth modifications from the entry's inputs.
fn mods(params: &Value) -> Result<Mods, Failure> {
    Ok(Mods {
        shift: num(params, "profile_shift", 0.0)?,
        root_fillet: num(params, "root_fillet", 0.0)?,
        tip_relief: num(params, "tip_relief", 0.0)?,
        relief_length: num(params, "relief_length", 0.0)?,
    })
}

fn cylindrical_gear(params: &Value, c: &Common, helix_angle: f64) -> Result<SpurGear, Failure> {
    let mut gear = SpurGear {
        teeth: int(params, "teeth", 20)?,
        module: num(params, "module", 2.0)?,
        pressure_angle: num(params, "pressure_angle", 20.0)?,
        helix_angle,
        backlash: c.backlash,
        flank_points: c.flank_points,
        mods: mods(params)?,
    };
    match params["dimension_mode"].as_str().unwrap_or("module") {
        "module" => {}
        "diameter" => {
            let diameter = num(params, "pitch_input", 40.0)?;
            gear.module = diameter * helix_angle.to_radians().cos() / f64::from(gear.teeth);
            if !(0.1..=50.0).contains(&gear.module) {
                return Err(Failure::Input("pitch_input", "При таком диаметре и числе зубьев модуль выходит за диапазон 0,1…50 мм".into()));
            }
        }
        "pins" if helix_angle == 0.0 => {
            gear.mods.shift = 0.0;
            gear.validate().map_err(profile_err)?;
            let pin = num(params, "roller_diameter", 3.4)?;
            let span = num(params, "over_rollers", 44.5882)?;
            if gear.mods.root_fillet != 0.0 || gear.mods.tip_relief != 0.0 || num(params, "crowning", 0.0)? != 0.0 {
                return Err(Failure::Input("over_rollers", "Для измерения по роликам задайте нулевые дополнительные скругление, фланкирование и бочкообразность".into()));
            }
            gear.set_over_pins(pin, span).map_err(profile_err)?;
        }
        _ => return Err(Failure::Input("dimension_mode", "Выберите доступный способ задания колеса".into())),
    }
    Ok(gear)
}

fn helix(params: &Value) -> Result<f64, Failure> {
    let beta = num(params, "helix_angle", 20.0)?;
    if beta.is_finite() && beta > 0.0 && beta <= 45.0 {
        Ok(beta)
    } else {
        Err(Failure::Input("helix_angle", "Угол должен быть больше нуля и не превышать 45°".into()))
    }
}

/// Facts about a spur, helical or herringbone gear (or worm wheel) for the reply.
fn describe(g: &SpurGear, name: &str) -> Value {
    let c = g.circles();
    let undercut = f64::from(g.teeth) < g.min_teeth_without_undercut();
    let mut out = json!({
        "body": name,
        "teeth": g.teeth,
        "module_mm": g.module,
        "pressure_angle_deg": g.pressure_angle,
        "pitch_diameter_mm": 2.0 * c.pitch,
        "tip_diameter_mm": 2.0 * c.tip,
        "root_diameter_mm": 2.0 * c.root,
        "base_diameter_mm": 2.0 * c.base,
        "centre_distance_note": "two meshing gears sit (z1 + z2) * transverse module / 2 apart",
        "warnings": if undercut {
            vec![format!(
                "Число зубьев {} ниже предела подрезания {:.1}. Модель не учитывает подрезание при нарезании. Избежать его позволяет коэффициент смещения {:.3}",
                g.teeth,
                g.min_teeth_without_undercut(),
                g.shift_to_avoid_undercut()
            )]
        } else { vec![] },
    });
    out["profile_shift"] = json!(g.mods.shift);
    let alpha_n = g.pressure_angle.to_radians();
    out["normal_pitch_mm"] = json!(PI * g.module);
    out["transverse_pitch_mm"] = json!(PI * g.transverse_module());
    out["transverse_base_pitch_mm"] = json!(PI * g.transverse_module() * g.transverse_pressure_angle().cos());
    out["normal_tooth_thickness_mm"] = json!(g.module * (PI / 2.0 + 2.0 * g.mods.shift * alpha_n.tan()) - g.backlash);
    if g.mods != Mods::default() {
        out["root_fillet_mm"] = json!(g.mods.root_fillet * g.module);
        out["tip_relief_mm"] = json!(g.mods.tip_relief);
    }
    if g.mods.shift != 0.0 {
        out["centre_distance_note"] = json!(
            "with profile shift, a mate whose shift is the opposite (x2 = -x1) keeps the standard centre distance (z1 + z2) * transverse module / 2; otherwise the gears sit further apart: inv(aw) = inv(at) + 2 tan(an) (x1 + x2) / (z1 + z2), a = a0 cos(at) / cos(aw)"
        );
    }
    if g.helix_angle > 0.0 {
        out["helix_angle_deg"] = json!(g.helix_angle);
        out["transverse_module_mm"] = json!(g.transverse_module());
        out["transverse_pressure_angle_deg"] = json!(g.transverse_pressure_angle().to_degrees());
        out["lead_mm"] = json!(PI * 2.0 * c.pitch / g.helix_angle.to_radians().tan());
    }
    out
}

/// Sections in a crowned spur's loft (ends, mid-width and between).
const CROWN_SECTIONS: usize = 7;

/// Extra thinning of a crowned tooth (total, both flanks) at height `z` of face width `b`.
fn crown_thinning(c: f64, z: f64, b: f64) -> f64 {
    let t = 2.0 * z / b - 1.0;
    2.0 * c * t * t
}

/// Build a gear. `params` is the entry's JSON input.
pub fn build(host: &mut dyn Host, kind: Kind, params: &Value) -> Result<Value, Failure> {
    let c = common(params)?;
    match kind {
        Kind::SpurPair => spur_pair::build_pair(host, params, &c),
        Kind::Spur | Kind::Helical | Kind::WormWheel => {
            let (g, right, mut extra) = if kind == Kind::WormWheel {
                let w = worm(params, &c)?;
                let right = hand(params)?;
                let g = w.wheel(int(params, "teeth", 30)?);
                let wc = w.circles();
                let centre = wc.pitch + g.circles().pitch;
                let ratio = f64::from(g.teeth) / f64::from(w.starts);
                (g, right, json!({
                    "worm_pitch_diameter_mm": 2.0 * wc.pitch,
                    "centre_distance_mm": centre,
                    "ratio": ratio,
                    "mating_note": "the worm's axis crosses this wheel's axis at 90 degrees, centre_distance_mm away; use the same module, starts, diameter factor, pressure angle and hand",
                    "approximation": "a helical wheel, not throated: line contact becomes point contact, fine for light loads and printing",
                }))
            } else if kind == Kind::Helical {
                let beta = helix(params)?;
                (cylindrical_gear(params, &c, beta)?, hand(params)?, json!({
                    "mating_note": "a mating gear on a parallel shaft needs the same helix angle and the opposite hand",
                }))
            } else {
                (cylindrical_gear(params, &c, 0.0)?, true, json!({}))
            };
            let thickness = length(params, "thickness", 10.0)?;
            let crown0 = if kind == Kind::Spur { num(params, "crowning", 0.0)? } else { 0.0 };
            if !(crown0.is_finite() && crown0 >= 0.0 && crown0 <= 0.1 * g.module) {
                return Err(Failure::Input("crowning", format!("Допустимый диапазон: 0…{:.3} мм (0.1 × модуля)", 0.1 * g.module)));
            }
            let first = SpurGear { backlash: g.backlash + crown_thinning(crown0, 0.0, thickness), ..g.clone() };
            let copies = if host.checking_fields() { 1 } else { first.teeth };
            let pts = first.profile_copies(copies).map_err(profile_err)?;
            check_bore(c.bore, g.circles().root)?;
            let name = match kind {
                Kind::Spur => format!("Spur gear z{} m{}", g.teeth, g.module),
                Kind::Helical => format!("Helical gear z{} m{} {}{}", g.teeth, g.module, if right { "RH" } else { "LH" }, g.helix_angle),
                _ => format!("Worm wheel z{} m{} {}", g.teeth, round(g.transverse_module()), if right { "RH" } else { "LH" }),
            };
            host.progress(0.1, "sketching profile");
            sketch_profile(host, c.plane, 0.0, &name, &pts, c.bore)?;
            let mut out = describe(&g, &name);
            let crowning = crown0;
            if kind == Kind::Spur && crowning > 0.0 {
                // Crowned teeth vary along the face: loft through sections whose teeth are thinned
                // by 2·c·(2z/b − 1)², c at each face, nothing at mid-width.
                let mut sections = vec![json!({"sketch": name})];
                for k in 1..CROWN_SECTIONS {
                    if host.cancelled() {
                        return Err(Failure::Cancelled);
                    }
                    let z = thickness * k as f64 / (CROWN_SECTIONS - 1) as f64;
                    let sk = format!("{name} section {}", k + 1);
                    let section = SpurGear { backlash: g.backlash + crown_thinning(crowning, z, thickness), ..g.clone() };
                    let pts = section.profile_copies(copies).map_err(profile_err)?;
                    host.progress(0.1 + 0.6 * k as f32 / CROWN_SECTIONS as f32, "sketching crowned sections");
                    sketch_profile(host, c.plane, z, &sk, &pts, c.bore)?;
                    sections.push(json!({"sketch": sk}));
                }
                host.progress(0.8, "lofting");
                host.run("solid.loft", json!({"sections": sections, "operation": "new", "body_name": name}))?;
            } else if kind == Kind::Spur {
                host.progress(0.6, "extruding");
                host.run("solid.extrude", json!({"distance": thickness, "operation": "new", "body_name": name}))?;
            } else {
                // Right hand: the teeth turn right-handed about the axis as they advance along it,
                // which is the sweep's positive twist (right hand about the direction of travel).
                let twist = g.twist(thickness).to_degrees() * if right { 1.0 } else { -1.0 };
                let axis = format!("{name} axis");
                sketch_axis(host, c.plane, &axis, &[("axis".into(), 0.0, thickness)])?;
                host.progress(0.5, "sweeping teeth");
                sweep(host, &name, &axis, "axis", &name, true, json!({"twist": deg(twist)}))?;
                out["hand"] = json!(if right { "right" } else { "left" });
                out["twist_deg"] = json!(twist);
            }
            out["profile_points"] = json!(pts.len());
            if crown0 > 0.0 {
                out["crowning_mm"] = json!(crown0);
                out["crowning_note"] = json!("each flank is thinned by crowning_mm at both faces, parabolically to nothing at mid-width, lofted through 7 sections");
            }
            merge(&mut out, extra.take());
            host.progress(1.0, "done");
            Ok(out)
        }
        Kind::Herringbone => {
            let beta = helix(params)?;
            let g = cylindrical_gear(params, &c, beta)?;
            let right = hand(params)?;
            let thickness = length(params, "thickness", 20.0)?;
            let pts = g.profile_copies(if host.checking_fields() { 1 } else { g.teeth }).map_err(profile_err)?;
            check_bore(c.bore, g.circles().root)?;
            let name = format!("Herringbone gear z{} m{} {}deg", g.teeth, g.module, g.helix_angle);
            let half = thickness / 2.0;
            // Both halves start from the same profile at mid-width and sweep outwards. Equal
            // twists about their own directions of travel would make one helix; opposite twists
            // make the V. `hand` is the hand of the half on the +normal side.
            let twist = g.twist(half).to_degrees() * if right { 1.0 } else { -1.0 };
            let (upper, lower, axis) = (name.clone(), format!("{name} lower"), format!("{name} axis"));
            host.progress(0.1, "sketching profiles");
            sketch_profile(host, c.plane, half, &upper, &pts, c.bore)?;
            sketch_profile(host, c.plane, half, &lower, &pts, c.bore)?;
            sketch_axis(host, c.plane, &axis, &[("up".into(), half, thickness), ("down".into(), half, 0.0)])?;
            host.progress(0.4, "sweeping upper half");
            sweep(host, &upper, &axis, "up", &name, true, json!({"twist": deg(twist)}))?;
            if host.cancelled() {
                return Err(Failure::Cancelled);
            }
            host.progress(0.7, "sweeping lower half");
            sweep(host, &lower, &axis, "down", &name, false, json!({"twist": deg(-twist)}))?;
            host.progress(1.0, "done");
            let mut out = describe(&g, &name);
            merge(&mut out, json!({
                "upper_hand": if right { "right" } else { "left" },
                "twist_each_half_deg": twist.abs(),
                "profile_points": pts.len(),
                "mating_note": "a mating herringbone gear needs the same helix angle and the opposite hand; herringbone gears need no thrust bearing because the halves cancel",
            }));
            Ok(out)
        }
        Kind::Bevel => {
            let b = BevelGear {
                teeth: int(params, "teeth", 20)?,
                mate_teeth: int(params, "mate_teeth", 20)?,
                module: num(params, "module", 2.0)?,
                pressure_angle: num(params, "pressure_angle", 20.0)?,
                backlash: c.backlash,
                flank_points: c.flank_points,
                face_width: num(params, "face_width", 0.0)?,
            };
            let name = format!("Bevel gear z{}:{} m{}", b.teeth, b.mate_teeth, b.module);
            let pts = cone_gear(host, &c, &b, &name, 0.0)?;
            let delta = b.pitch_angle();
            let len = b.axial_length();
            host.progress(1.0, "done");
            Ok(json!({
                "body": name,
                "teeth": b.teeth,
                "mate_teeth": b.mate_teeth,
                "module_mm": b.module,
                "pressure_angle_deg": b.pressure_angle,
                "pitch_angle_deg": delta.to_degrees(),
                "pitch_diameter_mm": 2.0 * b.pitch_radius(),
                "outside_diameter_mm": 2.0 * (b.pitch_radius() + b.module * delta.cos()),
                "cone_distance_mm": b.cone_distance(),
                "mean_cone_distance_mm": b.cone_distance() - b.face() / 2.0,
                "mean_module_mm": b.module * (1.0 - b.face() / (2.0 * b.cone_distance())),
                "inner_module_mm": b.module * b.toe_scale(),
                "mean_pitch_diameter_mm": 2.0 * b.pitch_radius() * (1.0 - b.face() / (2.0 * b.cone_distance())),
                "face_width_mm": b.face(),
                "axial_length_mm": len,
                "apex_distance_mm": b.apex_distance(),
                "profile_points": pts,
                "mating_note": "make the mate with teeth and mate_teeth swapped; the two axes meet at 90 degrees at the cone apex, apex_distance_mm along each gear's axis from its heel plane",
                "approximation": "Tredgold's back-cone approximation, the usual way straight bevel teeth are drawn",
            }))
        }
        Kind::Rack => {
            let module = num(params, "module", 2.0)?;
            let r = Rack {
                teeth: int(params, "teeth", 20)?,
                module,
                pressure_angle: num(params, "pressure_angle", 20.0)?,
                backlash: c.backlash,
                back: num(params, "back", RACK_BACK_MODULES * module)?,
            };
            let thickness = length(params, "thickness", 10.0)?;
            let pinion_teeth = int(params, "pinion_teeth", 16)?;
            let rack_pts = r.profile().map_err(profile_err)?;
            // Check the pinion before any command runs.
            let pinion = if pinion_teeth > 0 {
                let g = r.pinion_with(pinion_teeth, c.flank_points, mods(params)?);
                let (pts, centre) = r.pinion_in_mesh(&g, r.teeth / 2).map_err(profile_err)?;
                let bore = num(params, "pinion_bore", 0.0)?;
                check_bore(bore, g.circles().root).map_err(|_| {
                    Failure::Input("pinion_bore", format!("Введите 0 для построения без отверстия или диаметр меньше {:.3} мм", 1.8 * g.circles().root))
                })?;
                Some((g, pts, centre, bore))
            } else {
                None
            };
            let name = format!("Rack m{} x{}", r.module, r.teeth);
            host.progress(0.1, "sketching rack");
            sketch_profile(host, c.plane, 0.0, &name, &rack_pts, 0.0)?;
            host.run("solid.extrude", json!({"sketch": name, "distance": thickness, "operation": "new", "body_name": name}))?;
            let mut out = json!({
                "body": name,
                "teeth": r.teeth,
                "module_mm": r.module,
                "pressure_angle_deg": r.pressure_angle,
                "circular_pitch_mm": r.pitch(),
                "length_mm": r.length(),
                "back_mm": r.back,
                "pitch_line": "sketch y = 0; tips at y = module, root at y = -1.25 module, back at y = -1.25 module - back",
                "rack_points": rack_pts.len(),
            });
            if let Some((g, pts, centre, bore)) = pinion {
                let pname = format!("Pinion z{} m{}", g.teeth, g.module);
                host.progress(0.5, "sketching pinion");
                sketch_profile_at(host, c.plane, 0.0, &pname, &pts, bore, centre)?;
                host.run("solid.extrude", json!({"sketch": pname, "distance": thickness, "operation": "new", "body_name": pname}))?;
                let mut p = describe(&g, &pname);
                if let Some(o) = p.as_object_mut() {
                    o.remove("centre_distance_note");
                }
                p["centre_in_sketch_mm"] = json!([centre[0], centre[1]]);
                p["pitch_line_distance_mm"] = json!(centre[1]);
                p["rack_travel_per_turn_mm"] = json!(r.pitch() * f64::from(g.teeth));
                p["profile_points"] = json!(pts.len());
                out["pinion"] = p;
                out["mating_note"] = json!("the pinion's pitch circle touches the rack's pitch line; one pinion turn moves the rack rack_travel_per_turn_mm");
            }
            host.progress(1.0, "done");
            Ok(out)
        }
        Kind::Hypoid => {
            let h = Hypoid {
                gear_teeth: int(params, "gear_teeth", 37)?,
                pinion_teeth: int(params, "pinion_teeth", 11)?,
                module: num(params, "module", 2.0)?,
                pressure_angle: num(params, "pressure_angle", 20.0)?,
                spiral_angle: num(params, "spiral_angle", 30.0)?,
                offset: num(params, "offset", 8.0)?,
                backlash: c.backlash,
                flank_points: c.flank_points,
                face_width: num(params, "face_width", 0.0)?,
            };
            let build_pinion = match params.get("member").and_then(Value::as_str).unwrap_or("gear") {
                "gear" => false,
                "pinion" => true,
                _ => return Err(Failure::Input("member", "Выберите колесо или шестерню".into())),
            };
            // `hand` is the pinion's; the gear takes the other hand.
            let pinion_right = match params.get("hand").and_then(Value::as_str).unwrap_or("left") {
                "right" => true,
                "left" => false,
                _ => return Err(Failure::Input("hand", "Выберите правое или левое направление".into())),
            };
            let (gear, pinion) = h.members().map_err(profile_err)?;
            let (m, right) = if build_pinion { (&pinion, pinion_right) } else { (&gear, !pinion_right) };
            let twist = m.twist.to_degrees() * if right { 1.0 } else { -1.0 };
            let name = format!(
                "Hypoid {} z{}:{} m{} E{} {}",
                if build_pinion { "pinion" } else { "gear" },
                h.gear_teeth,
                h.pinion_teeth,
                h.module,
                h.offset,
                if right { "RH" } else { "LH" }
            );
            let pts = cone_gear(host, &c, &m.bevel, &name, twist)?;
            host.progress(1.0, "done");
            let facts = |mm: &gear::HypoidMember| {
                json!({
                    "teeth": mm.bevel.teeth,
                    "heel_module_mm": mm.bevel.module,
                    "spiral_angle_deg": mm.spiral.to_degrees(),
                    "pitch_angle_deg": mm.bevel.pitch_angle().to_degrees(),
                    "pitch_diameter_mm": 2.0 * mm.bevel.pitch_radius(),
                    "outside_diameter_mm": 2.0 * (mm.bevel.pitch_radius() + mm.bevel.module * mm.bevel.pitch_angle().cos()),
                    "cone_distance_mm": mm.bevel.cone_distance(),
                    "axial_length_mm": mm.bevel.axial_length(),
                    "apex_distance_mm": mm.bevel.apex_distance(),
                })
            };
            Ok(json!({
                "body": name,
                "member": if build_pinion { "pinion" } else { "gear" },
                "hand": if right { "right" } else { "left" },
                "twist_deg": twist,
                "offset_mm": h.offset,
                "offset_angle_deg": h.offset_angle().to_degrees(),
                "face_width_mm": m.bevel.face(),
                "ratio": f64::from(h.gear_teeth) / f64::from(h.pinion_teeth),
                "gear": facts(&gear),
                "pinion": facts(&pinion),
                "profile_points": pts,
                "mating_note": "run the entry again with the other member and the same inputs; the axes cross at 90 degrees, offset_mm apart, each apex about apex_distance_mm from its heel plane",
                "approximation": "spiral bevel members sized by first-order hypoid rules (offset angle, pinion spiral angle, enlarged pinion); pitch cones are those of a bevel pair and the flanks are not machine-generated, so expect to tune backlash and placement",
            }))
        }
        Kind::Internal => {
            let module = num(params, "module", 2.0)?;
            let g = InternalGear {
                teeth: int(params, "teeth", 60)?,
                module,
                pressure_angle: num(params, "pressure_angle", 20.0)?,
                backlash: c.backlash,
                flank_points: c.flank_points,
                rim: num(params, "rim", RIM_MODULES * module)?,
            };
            let thickness = length(params, "thickness", 10.0)?;
            let pinion_teeth = int(params, "pinion_teeth", 0)?;
            let pts = g.profile(0.0).map_err(profile_err)?;
            let gc = g.circles();
            let name = format!("Internal gear z{} m{}", g.teeth, g.module);
            host.progress(0.1, "sketching ring");
            // The outer circle and the toothed inner outline: the region between them is the ring.
            sketch_profile(host, c.plane, 0.0, &name, &pts, 2.0 * g.outer_radius())?;
            host.progress(0.6, "extruding");
            host.run("solid.extrude", json!({"sketch": name, "distance": thickness, "operation": "new", "body_name": name}))?;
            host.progress(1.0, "done");
            let mut warnings = Vec::new();
            if pinion_teeth > 0 && g.teeth < pinion_teeth + g.min_difference() {
                warnings.push(format!(
                    "Венец: {} зубьев, шестерня: {pinion_teeth}. Для этой проверки венцу нужно как минимум на {} зубьев больше. Возможен контакт вершин зубьев",
                    g.teeth, g.min_difference()
                ));
            }
            if gc.tip < gc.base {
                warnings.push("Вершины зубьев венца лежат внутри основной окружности. У вершины профиль переходит в радиальный отрезок".to_string());
            }
            Ok(json!({
                "body": name,
                "teeth": g.teeth,
                "module_mm": g.module,
                "pressure_angle_deg": g.pressure_angle,
                "pitch_diameter_mm": 2.0 * gc.pitch,
                "inner_diameter_mm": 2.0 * gc.tip,
                "centre_distance_mm": (pinion_teeth > 0 && pinion_teeth < g.teeth)
                    .then(|| module * f64::from(g.teeth - pinion_teeth) / 2.0),
                "ratio": (pinion_teeth > 0 && pinion_teeth < g.teeth)
                    .then(|| f64::from(g.teeth) / f64::from(pinion_teeth)),
                "base_diameter_mm": 2.0 * gc.base,
                "root_diameter_mm": 2.0 * gc.root,
                "outer_diameter_mm": 2.0 * g.outer_radius(),
                "rim_mm": g.rim,
                "profile_points": pts.len(),
                "mating_note": "a spur pinion with the same module and pressure angle meshes inside, its centre (ring teeth - pinion teeth) * module / 2 from the ring's centre",
                "warnings": warnings,
            }))
        }
        Kind::Planetary => {
            let module = num(params, "module", 2.0)?;
            let p = Planetary {
                sun_teeth: int(params, "sun_teeth", 12)?,
                planet_teeth: int(params, "planet_teeth", 18)?,
                planets: int(params, "planets", 3)?,
                module,
                pressure_angle: num(params, "pressure_angle", 20.0)?,
                backlash: num(params, "backlash", 0.03)?,
                flank_points: c.flank_points,
                rim: num(params, "rim", RIM_MODULES * module)?,
                mods: Mods { shift: 0.0, ..mods(params)? },
            };
            let thickness = length(params, "thickness", 10.0)?;
            let ((sun, _), planets, (ring, _)) = p.layout_profiles(host.checking_fields()).map_err(profile_err)?;
            let sun_bore = num(params, "sun_bore", 0.0)?;
            check_bore(sun_bore, p.carrier_radius() - module * f64::from(p.planet_teeth) / 2.0 - 1.25 * module)
                .map_err(|f| match f { Failure::Input(_, r) => Failure::Input("sun_bore", r), other => other })?;
            let planet_bore = num(params, "planet_bore", 0.0)?;
            check_bore(planet_bore, module * f64::from(p.planet_teeth) / 2.0 - 1.25 * module)
                .map_err(|f| match f { Failure::Input(_, r) => Failure::Input("planet_bore", r), other => other })?;

            let z = p.ring_teeth();
            let tag = format!("z{}/{}/{} m{}", p.sun_teeth, p.planet_teeth, z, module);
            let mut bodies = Vec::new();
            let mut extrude = |host: &mut dyn Host, name: &str| -> Result<(), Failure> {
                host.run("solid.extrude", json!({"sketch": name, "distance": thickness, "operation": "new", "body_name": name}))?;
                bodies.push(name.to_string());
                Ok(())
            };
            host.progress(0.05, "sun");
            let sun_name = format!("Sun {tag}");
            sketch_profile(host, c.plane, 0.0, &sun_name, &sun, sun_bore)?;
            extrude(host, &sun_name)?;
            let mut centres = Vec::new();
            for (i, (pts, centre)) in planets.iter().enumerate() {
                host.progress(0.1 + 0.6 * i as f32 / planets.len() as f32, "planets");
                let name = format!("Planet {} {tag}", i + 1);
                sketch_profile_at(host, c.plane, 0.0, &name, pts, planet_bore, *centre)?;
                extrude(host, &name)?;
                centres.push(json!([round(centre[0]), round(centre[1])]));
            }
            host.progress(0.8, "ring");
            let ring_name = format!("Ring {tag}");
            sketch_profile(host, c.plane, 0.0, &ring_name, &ring, 2.0 * p.ring().outer_radius())?;
            extrude(host, &ring_name)?;
            host.progress(1.0, "done");
            let limit = 2.0 / p.pressure_angle.to_radians().sin().powi(2);
            let mut warnings: Vec<String> = [p.sun_teeth, p.planet_teeth]
                .iter()
                .filter(|&&t| f64::from(t) < limit)
                .map(|t| format!("Число зубьев {t} ниже предела подрезания ({limit:.1}). Модель не учитывает подрезание при нарезании"))
                .collect();
            if p.backlash == 0.0 {
                warnings.push("При нулевом боковом зазоре прямые отрезки профилей могут слегка пересекаться в местах касания зубьев".into());
            }
            Ok(json!({
                "bodies": bodies,
                "sun_teeth": p.sun_teeth,
                "planet_teeth": p.planet_teeth,
                "ring_teeth": z,
                "planets": p.planets,
                "module_mm": module,
                "carrier_radius_mm": p.carrier_radius(),
                "sun_pitch_diameter_mm": module * f64::from(p.sun_teeth),
                "planet_pitch_diameter_mm": module * f64::from(p.planet_teeth),
                "ring_pitch_diameter_mm": module * f64::from(z),
                "planet_centres_mm": centres,
                "ratio_ring_fixed": p.ratio(),
                "ratio_note": "ring held: sun to carrier is ratio_ring_fixed : 1; carrier held: sun to ring is ring/sun teeth, reversed; sun held: ring to carrier is 1 + sun/ring teeth",
                "ring_outer_diameter_mm": 2.0 * p.ring().outer_radius(),
                "rim_mm": p.rim,
                "warnings": warnings,
            }))
        }
        Kind::Cycloidal => {
            let g = CycloidalGear {
                teeth: int(params, "teeth", 60)?,
                mate_teeth: int(params, "mate_teeth", 10)?,
                module: num(params, "module", 1.0)?,
                backlash: c.backlash,
                flank_points: int(params, "flank_points", 12)?,
            };
            let both = match params.get("build").and_then(Value::as_str).unwrap_or("both") {
                "both" => true,
                "gear" => false,
                _ => return Err(Failure::Input("build", "Выберите пару колёс или одно колесо".into())),
            };
            let thickness = length(params, "thickness", 6.0)?;
            check_bore(c.bore, g.root_radius())?;
            let mate_bore = num(params, "mate_bore", 0.0)?;
            if both {
                check_bore(mate_bore, g.mate().root_radius())
                    .map_err(|f| match f { Failure::Input(_, r) => Failure::Input("mate_bore", r), other => other })?;
            }
            let mut facts = json!({
                "teeth": g.teeth, "mate_teeth": g.mate_teeth, "module_mm": g.module,
                "pitch_diameter_mm": 2.0 * g.pitch_radius(), "tip_diameter_mm": 2.0 * g.tip_radius(),
                "root_diameter_mm": 2.0 * g.root_radius(), "mate_pitch_diameter_mm": 2.0 * g.mate().pitch_radius(),
                "mate_tip_diameter_mm": 2.0 * g.mate().tip_radius(), "mate_root_diameter_mm": 2.0 * g.mate().root_radius(),
                "centre_distance_mm": g.pitch_radius() + g.mate().pitch_radius(),
                "ratio": f64::from(g.teeth) / f64::from(g.mate_teeth)
            });
            if host.checking_fields() {
                g.check_pair_profiles().map_err(profile_err)?;
                return Ok(facts);
            }
            let ((gear_pts, _), (mate_pts, mate_centre)) = g.pair().map_err(profile_err)?;
            let name = format!("Cycloidal gear z{} m{}", g.teeth, g.module);
            let mate_name = format!("Cycloidal gear z{} m{}", g.mate_teeth, g.module);
            let mate_name = if mate_name == name { format!("{mate_name} mate") } else { mate_name };
            host.progress(0.1, "gear");
            sketch_profile(host, c.plane, 0.0, &name, &gear_pts, c.bore)?;
            host.run("solid.extrude", json!({"sketch": name, "distance": thickness, "operation": "new", "body_name": name}))?;
            let mut bodies = vec![name.clone()];
            if both {
                host.progress(0.5, "mate");
                sketch_profile_at(host, c.plane, 0.0, &mate_name, &mate_pts, mate_bore, mate_centre)?;
                host.run("solid.extrude", json!({"sketch": mate_name, "distance": thickness, "operation": "new", "body_name": mate_name}))?;
                bodies.push(mate_name);
            }
            host.progress(1.0, "done");
            merge(&mut facts, json!({
                "bodies": bodies,
                "profile_points": gear_pts.len(),
                "mating_note": "cycloidal teeth are drawn for one mate: they run correctly only with that tooth count and exactly at centre_distance_mm (the mate is placed there on +x)",
            }));
            Ok(facts)
        }
        Kind::CycloidalDrive => {
            let d = CycloidalDrive {
                pins: int(params, "pins", 12)?,
                pin_circle: num(params, "pin_circle_diameter", 60.0)? / 2.0,
                pin_radius: num(params, "pin_diameter", 6.0)? / 2.0,
                eccentricity: num(params, "eccentricity", 1.5)?,
                lobe_points: int(params, "lobe_points", 60)?,
                disc_clearance: num(params, "disc_clearance", 0.03)?,
            };
            let thickness = length(params, "thickness", 8.0)?;
            let wall = length(params, "housing_wall", 5.0)?;
            let disc = d.disc_outline(host.checking_fields()).map_err(profile_err)?;
            let e = d.eccentricity;
            // The disc's smallest radius about its own centre bounds what can be cut from it.
            let inner = disc.iter().map(|p| p[0].hypot(p[1])).fold(f64::MAX, f64::min);
            let disc_bore = num(params, "disc_bore", 0.0)?;
            if !(disc_bore >= 0.0 && disc_bore < 2.0 * inner - 4.0) {
                return Err(Failure::Input("disc_bore", format!("Введите 0 для построения без отверстия или диаметр меньше {:.3} мм", 2.0 * inner - 4.0)));
            }
            let holes = int(params, "output_holes", 0)?;
            let out_pin = num(params, "output_pin_diameter", 5.0)?;
            let out_circle = num(params, "output_circle_diameter", (disc_bore / 2.0 + inner) / 1.0)? / 2.0;
            let hole_d = out_pin + 2.0 * e;
            if holes > 0 {
                if holes > 24 {
                    return Err(Failure::Input("output_holes", "Допустимый диапазон: 0…24".into()));
                }
                if !(out_pin > 0.0) {
                    return Err(Failure::Input("output_pin_diameter", "Введите значение больше нуля".into()));
                }
                let fits = out_circle - hole_d / 2.0 > disc_bore / 2.0 + 1.0
                    && out_circle + hole_d / 2.0 < inner - 1.0
                    && (holes == 1 || 2.0 * out_circle * (PI / f64::from(holes)).sin() > hole_d + 1.0);
                if !fits {
                    return Err(Failure::Input(
                        "output_holes",
                        format!("Отверстия (количество {holes}, диаметр {hole_d:.3} мм) не помещаются в диске на окружности диаметром {:.3} мм", 2.0 * out_circle),
                    ));
                }
            }
            let mut facts = json!({"lobes": d.pins - 1, "ratio": d.ratio(), "disc_min_radius_mm": inner,
                "housing_outer_diameter_mm": 2.0 * (d.pin_circle + wall)});
            if d.disc_clearance == 0.0 {
                facts["warnings"] = json!(["При нулевом зазоре прямые отрезки профиля диска могут слегка заходить в цевки в местах касания"]);
            }
            if holes > 0 {
                facts["output"] = json!({"holes": holes, "hole_diameter_mm": hole_d, "pin_diameter_mm": out_pin,
                    "circle_diameter_mm": 2.0 * out_circle,
                    "note": "output pins sit on a carrier centred on the drive's axis, on this circle; each orbits inside its hole"});
            } else { facts["output"] = Value::Null; }
            if host.checking_fields() { return Ok(facts); }
            let bore = d.housing_bore().map_err(profile_err)?;
            let tag = format!("{} pins", d.pins);
            let disc_name = format!("Cycloid disc {tag}");
            let housing_name = format!("Pin housing {tag}");
            host.progress(0.1, "disc");
            let disc_pts: Vec<[f64; 2]> = disc.iter().map(|p| [p[0] + e, p[1]]).collect();
            host.run("sketch.create", json!({"plane": c.plane, "name": disc_name}))?;
            let pts: Vec<Value> = disc_pts.iter().map(|p| json!([round(p[0]), round(p[1])])).collect();
            host.run("sketch.line", json!({"points": pts, "closed": true}))?;
            if disc_bore > 0.0 {
                host.run("sketch.circle.center", json!({"center": [round(e), 0.0], "diameter": disc_bore}))?;
            }
            // Output holes on a circle about the disc's own centre.
            for k in 0..holes {
                let a = 2.0 * PI * f64::from(k) / f64::from(holes);
                host.run("sketch.circle.center", json!({"center": [round(e + out_circle * a.cos()), round(out_circle * a.sin())], "diameter": round(hole_d)}))?;
            }
            host.run("sketch.finish", json!({}))?;
            if host.cancelled() {
                return Err(Failure::Cancelled);
            }
            host.run("solid.extrude", json!({"sketch": disc_name, "distance": thickness, "operation": "new", "body_name": disc_name}))?;
            host.progress(0.6, "housing");
            sketch_profile(host, c.plane, 0.0, &housing_name, &bore, 2.0 * (d.pin_circle + wall))?;
            host.run("solid.extrude", json!({"sketch": housing_name, "distance": thickness, "operation": "new", "body_name": housing_name}))?;
            host.progress(1.0, "done");
            merge(&mut facts, json!({
                "bodies": [disc_name, housing_name],
                "pins": d.pins,
                "ratio_note": "one input (eccentric) turn moves the disc back by one lobe: ratio : 1, disc turning opposite to the input",
                "eccentricity_mm": e,
                "disc_centre_mm": [e, 0.0],
                "pin_circle_diameter_mm": 2.0 * d.pin_circle,
                "profile_points": disc_pts.len(),
                "assembly_note": "the disc is placed as it sits with the eccentric pointing along +x; the input shaft is on the housing's axis",
            }));
            Ok(facts)
        }
        Kind::Worm => {
            let w = worm(params, &c)?;
            let right = hand(params)?;
            let wc = w.circles();
            check_bore(c.bore, wc.root)?;
            let lead = w.lead();
            let len = length(params, "length", WORM_PITCH_COUNT * PI * w.module)?;
            let turns = len / lead;
            if turns > 40.0 {
                return Err(Failure::Input("length", format!("Длина не должна превышать 40 витков ({:.1} мм)", 40.0 * lead)));
            }
            w.check_tooth_widths().map_err(profile_err)?;
            let base = format!("Worm m{} x{} {}", w.module, w.starts, if right { "RH" } else { "LH" });
            let mut name = base.clone();
            if !host.checking_fields() {
                let list = host.run("component.list", json!({}))?;
                let names: std::collections::HashSet<&str> = list["components"].as_array().into_iter().flatten()
                    .flat_map(|object| ["bodies", "features", "sketches"].into_iter()
                        .flat_map(move |key| object[key].as_array().into_iter().flatten().filter_map(Value::as_str)))
                    .collect();
                let mut copy = 1;
                while names.contains(name.as_str()) || names.contains(format!("{name} blank").as_str())
                    || (1..=w.starts).any(|i| names.contains(format!("{name} groove {i}").as_str())) {
                    copy += 1;
                    name = format!("{base} ({copy})");
                }
                cut_worm_grooves(host, &c, &w, right, len, &name)?;
            }
            host.progress(1.0, "done");
            Ok(json!({
                "body": name,
                "starts": w.starts,
                "hand": if right { "right" } else { "left" },
                "axial_module_mm": w.module,
                "axial_pitch_mm": PI * w.module,
                "lead_mm": lead,
                "lead_angle_deg": w.lead_angle().to_degrees(),
                "pitch_diameter_mm": 2.0 * wc.pitch,
                "tip_diameter_mm": 2.0 * wc.tip,
                "root_diameter_mm": 2.0 * wc.root,
                "length_mm": len,
                "sections": w.starts,
                "profile_points": 4,
                "mating_note": "make the wheel with the worm-wheel entry using the same module, starts, diameter factor, pressure angle and hand",
            }))
        }
    }
}

/// Cut the straight-sided ZA spaces into a blank with finished end faces.
fn cut_worm_grooves(host: &mut dyn Host, c: &Common, w: &Worm, right: bool, len: f64, name: &str) -> Result<(), Failure> {
    let circles = w.circles();
    let blank = format!("{name} blank");
    host.run("sketch.create", json!({"plane": c.plane, "name": blank}))?;
    for diameter in [2.0 * circles.tip, c.bore] {
        if diameter > 0.0 {
            host.run("sketch.circle.center", json!({"center":[0,0], "diameter": diameter}))?;
        }
    }
    host.run("sketch.finish", json!({}))?;
    host.run("solid.extrude", json!({"sketch":blank, "distance":len, "operation":"new", "body_name":name}))?;

    let pitch = PI * w.module;
    let lead = w.lead();
    let outer = circles.tip + 0.2 * w.module;
    let half_space = |r| (pitch - w.axial_tooth_thickness(r)) / 2.0;
    let (groove_plane, axis) = match c.plane { "XZ" => ("XY", "Y"), "YZ" => ("XY", "X"), _ => ("XZ", "Z") };
    for i in 0..w.starts {
        if host.cancelled() { return Err(Failure::Cancelled); }
        // Overrun each end by a complete turn and the cutter half-width so all
        // azimuths are cut up to the two flat faces, also for fractional turns.
        let margin = lead + half_space(outer).max(pitch / 2.0);
        let start = -lead - (f64::from(i) + 0.5) * pitch;
        let at = |r: f64, dz: f64| {
            let z = start + dz;
            match c.plane { "XZ" => [r,z], "YZ" => [z,r], _ => [r,-z] }
        };
        let groove = format!("{name} groove {}", i + 1);
        let points = [at(circles.root, -half_space(circles.root)), at(outer, -half_space(outer)),
                      at(outer, half_space(outer)), at(circles.root, half_space(circles.root))];
        sketch_profile(host, groove_plane, 0.0, &groove, &points, 0.0)?;
        host.run("solid.coil", json!({"sketch":groove, "axis":axis, "pitch":lead,
            "revolutions":(len + margin - start) / lead, "clockwise":!right, "operation":"cut", "targets":[name]}))?;
    }
    Ok(())
}

/// A cone gear: the heel profile swept towards the apex while it shrinks (and turns by
/// `twist_deg`, for spiral teeth); then the bore, cut through this body only. Returns the
/// profile's point count.
fn cone_gear(host: &mut dyn Host, c: &Common, b: &BevelGear, name: &str, twist_deg: f64) -> Result<usize, Failure> {
    let pts = b.profile().map_err(profile_err)?;
    let root = b.pitch_radius() - 1.25 * b.module * b.pitch_angle().cos();
    // The bore must clear the toe's root too.
    check_bore(c.bore, root * b.toe_scale())?;
    let axis = format!("{name} axis");
    let len = b.axial_length();
    host.progress(0.1, "sketching heel profile");
    sketch_profile(host, c.plane, 0.0, name, &pts, 0.0)?;
    sketch_axis(host, c.plane, &axis, &[("axis".into(), 0.0, len)])?;
    host.progress(0.4, "sweeping teeth towards the apex");
    let mut opts = json!({"scale": round(b.toe_scale()).to_string()});
    if twist_deg != 0.0 {
        opts["twist"] = json!(deg(twist_deg));
    }
    sweep(host, name, &axis, "axis", name, true, opts)?;
    if c.bore > 0.0 {
        host.progress(0.8, "boring");
        cut_bore(host, c, name, len)?;
    }
    Ok(pts.len())
}

fn cut_bore(host: &mut dyn Host, c: &Common, name: &str, len: f64) -> Result<(), Failure> {
    let bore = format!("{name} bore");
    host.run("sketch.create", json!({"plane": c.plane, "name": bore}))?;
    host.run("sketch.circle.center", json!({"center": [0, 0], "diameter": c.bore}))?;
    host.run("sketch.finish", json!({}))?;
    host.run("solid.extrude", json!({"sketch": bore, "distance": len, "operation": "cut", "targets": [name]}))?;
    Ok(())
}

fn worm(params: &Value, c: &Common) -> Result<Worm, Failure> {
    let w = Worm {
        starts: int(params, "starts", 1)?,
        module: num(params, "module", 2.0)?,
        diameter_factor: num(params, "diameter_factor", 10.0)?,
        pressure_angle: num(params, "pressure_angle", 20.0)?,
        backlash: c.backlash,
        flank_points: c.flank_points,
    };
    w.validate().map_err(profile_err)?;
    Ok(w)
}

fn merge(out: &mut Value, extra: Value) {
    if let (Some(o), Value::Object(e)) = (out.as_object_mut(), extra) {
        o.extend(e);
    }
}

/// Micrometre precision keeps the JSON small.
fn round(x: f64) -> f64 {
    // `+ 0.0` turns -0.0 into 0.0.
    (x * 1e6).round() / 1e6 + 0.0
}

#[cfg(target_arch = "wasm32")]
mod component {
    wit_bindgen::generate!({ world: "command-dialog-plugin", path: "wit" });

    use super::{Failure, Host};
    use craft::plugin::types::{FieldFailure, PluginError};
    use craft::plugin::{commands, control};
    use serde_json::Value;

    struct Wasm;
    impl Host for Wasm {
        fn run(&mut self, command: &str, args: Value) -> Result<Value, Failure> {
            match commands::run(command, &args.to_string()) {
                Ok(text) => Ok(serde_json::from_str(&text).unwrap_or(Value::Null)),
                Err(error) => Err(Failure::Host(error)),
            }
        }
        fn progress(&mut self, fraction: f32, message: &str) {
            control::progress(fraction, message);
        }
        fn cancelled(&mut self) -> bool {
            control::cancelled()
        }
    }

    struct Plugin;
    impl exports::craft::plugin::dialog_provider::Guest for Plugin {
        fn update_fields(entry: String, values: String) -> Result<String, PluginError> {
            let params: Value = serde_json::from_str(&values).map_err(|_| PluginError::InvalidInput(
                FieldFailure { field: "params".into(), reason: "Проверьте формат параметров".into() }
            ))?;
            Ok(super::dialog_status(&entry, &params).to_string())
        }
    }
    impl exports::craft::plugin::entry::Guest for Plugin {
        fn execute(entry: String, params: String) -> Result<String, PluginError> {
            let Some(kind) = super::Kind::from_entry(&entry) else {
                return Err(PluginError::InvalidInput(FieldFailure { field: "entry".into(), reason: format!("Неизвестная команда {entry}") }));
            };
            let params: Value = serde_json::from_str(&params).map_err(|e| {
                PluginError::InvalidInput(FieldFailure { field: "params".into(), reason: format!("Некорректный JSON параметров (строка {}, столбец {})", e.line(), e.column()) })
            })?;
            match super::build_for_host(&mut Wasm, kind, &params) {
                Ok(v) => Ok(v.to_string()),
                Err(Failure::Input(field, reason)) => {
                    Err(PluginError::InvalidInput(FieldFailure { field: field.into(), reason: super::input_message(&entry, field, reason) }))
                }
                Err(Failure::Host(error)) => Err(error),
                Err(Failure::Cancelled) => Err(PluginError::Cancelled),
            }
        }
    }

    export!(Plugin);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake(Vec<(String, Value)>);
    impl Host for Fake {
        fn run(&mut self, command: &str, args: Value) -> Result<Value, Failure> {
            if command == "plugin.preview" { return Ok(json!({"preview": true})); }
            self.0.push((command.into(), args));
            Ok(json!({}))
        }
        fn progress(&mut self, _: f32, _: &str) {}
        fn cancelled(&mut self) -> bool {
            false
        }
    }

    #[test]
    fn spur_pair_preview_places_both_bores_and_recalculates_the_driven_member() {
        for z2 in [20, 39, 40] {
            let params = json!({"mate_teeth":z2,"bore":8,"mate_bore":12,"thickness":9,"mate_thickness":14});
            let mut host = Fake::default();
            let pair = build_for_host(&mut host, Kind::SpurPair, &params).unwrap();
            let distance = f64::from(20 + z2);
            assert_eq!(pair["centre_distance_mm"], distance);
            assert_eq!(pair["ratio"], f64::from(z2) / 20.);
            let bores: Vec<_> = host.0.iter().filter(|(op,_)| op == "sketch.circle.center").collect();
            assert_eq!(bores[0].1, json!({"center":[0.0,0.0],"diameter":8.0}));
            assert_eq!(bores[1].1, json!({"center":[distance,0.0],"diameter":12.0}));
            let bodies: Vec<_> = host.0.iter().filter(|(op,_)| op == "solid.extrude").collect();
            assert_eq!(bodies.len(), 2);
            assert_ne!(bodies[0].1["body_name"], bodies[1].1["body_name"]);
            assert_eq!(bodies[0].1["distance"], 9.);
            assert_eq!(bodies[1].1["distance"], 14.);
            let fields = dialog_status("spur-pair", &params);
            assert_eq!(fields["calc_mate_pitch_diameter_mm"]["value"], (2*z2).to_string());
            assert_eq!(fields["notice"]["value"], "Нет замечаний");
        }
    }

    #[test]
    fn spur_pair_reports_the_offending_member_before_drawing() {
        for (params, field) in [(json!({"mate_bore":100}), "mate_bore"), (json!({"teeth":6,"mate_teeth":100}), "teeth"),
                                (json!({"mate_teeth":6,"teeth":100}), "mate_teeth"), (json!({"mate_thickness":0}), "mate_thickness")] {
            let mut host = Fake::default();
            assert!(matches!(build(&mut host, Kind::SpurPair, &params), Err(Failure::Input(key, _)) if key == field));
            assert!(host.0.is_empty());
            assert!(dialog_status("spur-pair", &params)["notice"]["hint"].as_str().unwrap().contains(field_help("spur-pair", field).unwrap().0.split(" (").next().unwrap()));
        }
    }

    #[test]
    fn dialog_dimensions_match_built_geometry_for_every_entry() {
        let manifest: Value = serde_json::from_str(include_str!("../package/plugin.json")).unwrap();
        for entry in manifest["runtime"]["entries"].as_array().unwrap() {
            let name = entry["name"].as_str().unwrap();
            let kind = Kind::from_entry(name).unwrap();
            for module in [1.5, 2.5] {
                let params = json!({"module":module,"pinion_teeth":16,"output_holes":1,"disc_bore":6,"output_circle_diameter":30});
                let result = build(&mut Fake::default(), kind, &params).unwrap();
                let fields = dialog_status(name, &params);
                for key in calculated_fields(name) {
                    let actual = key.split("__").try_fold(&result, |obj,k| obj.get(k))
                        .and_then(Value::as_f64).unwrap_or_else(|| panic!("{name}: {key}"));
                    let value = &fields[format!("calc_{key}")];
                    assert_eq!(value["visible"], true, "{name}/{key}");
                    assert_eq!(value["value"], round(actual).to_string().replace('.', ","), "{name}/{key}");
                }
            }
        }
        let rack = dialog_status("rack", &json!({"pinion_teeth":0}));
        assert_eq!(rack["calc_pinion__pitch_diameter_mm"]["visible"], false);
        let disc = dialog_status("cycloidal-drive", &json!({"output_holes":0}));
        assert_eq!(disc["calc_output__hole_diameter_mm"]["visible"], false);
    }

    #[test]
    fn standard_reference_dimensions() {
        // GOST 19624-74, appendix 4, tables 1 and 2 (geometry independent of profile shift).
        let r = build(&mut Fake::default(), Kind::Bevel, &json!({"teeth":15,"mate_teeth":30,"module":5,"face_width":25})).unwrap();
        for (key, expected) in [("cone_distance_mm",83.8525),("mean_cone_distance_mm",71.3525),
            ("mean_module_mm",4.2546),("inner_module_mm",3.5093),("mean_pitch_diameter_mm",63.8190)] {
            assert!((r[key].as_f64().unwrap()-expected).abs()<0.001, "{key}");
        }
        // Unshifted reference circles, external and internal gearing and axial worm pitch.
        let r = build(&mut Fake::default(), Kind::Internal, &json!({"teeth":60,"module":2})).unwrap();
        assert_eq!(r["inner_diameter_mm"],116.0);
        assert_eq!(r["root_diameter_mm"],125.0);
        let r = build(&mut Fake::default(), Kind::Worm, &json!({"module":2,"starts":2,"diameter_factor":10})).unwrap();
        assert_eq!(r["pitch_diameter_mm"],20.0);
        assert!((r["lead_mm"].as_f64().unwrap()-4.*PI).abs()<1e-10);
        assert!((r["lead_angle_deg"].as_f64().unwrap()-11.30993247).abs()<1e-6);
    }

    #[test]
    fn status_recovers_without_overwriting_edited_inputs() {
        let params = json!({"module": 2.0, "backlash": 3.8});
        let bad = dialog_status("spur", &params);
        assert!(bad.get("backlash").is_none());
        assert!(bad["notice"]["hint"].as_str().unwrap().contains("Боковой зазор"));
        assert_eq!(bad["notice"]["visible"], true);
        assert_eq!(bad["calc_pitch_diameter_mm"]["value"], "—");
        assert_eq!(dialog_status("worm", &params)["length"]["default"], 12.0 * PI);
        assert_eq!(dialog_status("spur", &json!({"backlash": 0.1}))["notice"]["value"], "Нет замечаний");
        let warning = dialog_status("spur", &json!({"teeth": 10}));
        assert_eq!(warning["notice"]["visible"], true);
        assert!(warning["notice"]["hint"].as_str().unwrap().contains("подрезания"));
    }

    #[test]
    fn gear_dimension_inputs_drive_the_built_profile() {
        for (kind, beta) in [(Kind::Spur, 0.0_f64), (Kind::Helical, 30.0), (Kind::Herringbone, 30.0)] {
            let params = json!({"dimension_mode":"diameter","pitch_input":60,"teeth":20,"helix_angle":beta,"module":2});
            let result = build(&mut Fake::default(), kind, &params).unwrap();
            assert!((result["pitch_diameter_mm"].as_f64().unwrap() - 60.0).abs() < 1e-8);
            assert!((result["module_mm"].as_f64().unwrap() - 3.0 * beta.to_radians().cos()).abs() < 1e-8);
        }
        // KHK's rounded 20-tooth reference and an odd-tooth case with explicit thinning.
        for (z, span, backlash, shift) in [(20, 22.2941, 0.0, 0.0), (21, 23.41490634, 0.03, 0.15)] {
            let p = json!({"dimension_mode":"pins","module":1,"teeth":z,"pressure_angle":20,
                "roller_diameter":1.7,"over_rollers":span,"backlash":backlash,"profile_shift":0.8});
            let result = build(&mut Fake::default(), Kind::Spur, &p).unwrap();
            assert!((result["profile_shift"].as_f64().unwrap() - shift).abs() < 0.0001);
            assert!((result["tip_diameter_mm"].as_f64().unwrap() - (f64::from(z) + 2.0 * (1.0 + shift))).abs() < 0.0002);
        }
        let bad = dialog_status("spur", &json!({"dimension_mode":"pins","over_rollers":1}));
        assert_eq!(bad["notice"]["visible"], true);
        assert_eq!(bad["over_rollers"]["visible"], true);
    }

    #[test]
    fn dialog_calculations_follow_gear_geometry() {
        let value = |entry, params, key: &str| {
            dialog_status(entry, &params)[format!("calc_{key}")]["value"].as_str().unwrap()
                .replace(',', ".").parse::<f64>().unwrap()
        };
        for module in [2., 3.] {
            assert_eq!(value("spur", json!({"module": module, "teeth": 20}), "pitch_diameter_mm"), module * 20.);
            let actual = value("helical", json!({"module": module, "teeth": 20, "helix_angle": 30}), "pitch_diameter_mm");
            assert!((actual - module * 20. / 30_f64.to_radians().cos()).abs() < 0.000001);
            assert_eq!(value("worm", json!({"module": module, "diameter_factor": 10}), "pitch_diameter_mm"), module * 10.);
            assert_eq!(value("bevel", json!({"module": module, "teeth": 20, "mate_teeth": 20}), "pitch_angle_deg"), 45.);
        }
        assert_eq!(dialog_status("rack", &json!({"module": 3}))["back"]["default"], 7.5);
        assert!(dialog_status("rack", &json!({"module": 3, "back": 9})).get("back").is_none());
    }

    #[test]
    fn invalid_over_pins_measurement_explains_preview_and_recovers() {
        let mut params = json!({"dimension_mode": "pins", "module": 2.0, "teeth": 20,
            "pressure_angle": 20.0, "roller_diameter": 3.4, "over_rollers": 37.5});
        let mut host = Fake::default();
        assert_eq!(build_for_host(&mut host, Kind::Spur, &params).unwrap(), json!({}));
        let Err(Failure::Input(field, reason)) = build(&mut host, Kind::Spur, &params)
            else { panic!("expected a measurement error") };
        assert_eq!(field, "over_rollers");
        assert!(host.0.is_empty());
        assert!(reason.contains("37,5 мм") && reason.contains("40,988 мм"));
        let message = input_message("spur", field, reason);
        assert_eq!(dialog_status("spur", &params)["notice"]["hint"], message);

        params["over_rollers"] = json!(44.6);
        let result = build_for_host(&mut host, Kind::Spur, &params).unwrap();
        assert_eq!(result["pitch_diameter_mm"], 40.0);
        assert!(host.0.iter().any(|(command, _)| command == "solid.extrude"));
        assert_eq!(dialog_status("spur", &params)["notice"]["value"], "Нет замечаний");
    }

    #[test]
    fn preview_recovers_after_invalid_backlash() {
        let mut host = Fake::default();
        let invalid = json!({"module": 2, "backlash": 3.8});
        assert_eq!(build_for_host(&mut host, Kind::Spur, &invalid).unwrap(), json!({}));
        assert!(host.0.is_empty());
        assert!(matches!(build(&mut host, Kind::Spur, &invalid), Err(Failure::Input("backlash", _))));

        for kind in [Kind::Spur, Kind::Helical, Kind::Herringbone, Kind::Bevel, Kind::Worm, Kind::WormWheel,
                     Kind::Rack, Kind::Hypoid, Kind::Internal, Kind::Planetary, Kind::Cycloidal, Kind::CycloidalDrive] {
            let mut preview = Fake::default();
            let mut applied = Fake::default();
            let params = json!({"module": 2, "backlash": 0.1});
            assert_eq!(build_for_host(&mut preview, kind, &params).unwrap(), build(&mut applied, kind, &params).unwrap());
            assert!(!preview.0.is_empty());
            assert_eq!(preview.0.len(), applied.0.len());
            for ((op, drawn), (built_op, mut built)) in preview.0.into_iter().zip(applied.0) {
                assert_eq!(op, built_op);
                if kind == Kind::Herringbone && op == "solid.sweep" && built["operation"] == "join" {
                    built["operation"] = json!("new");
                    built["body_name"] = built["sketch"].clone();
                    built.as_object_mut().unwrap().remove("targets");
                }
                assert_eq!(drawn, built);
            }
        }
    }

    #[test]
    fn issues_sketch_then_extrude() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Spur, &json!({"teeth": 24, "module": 1.5, "bore": 8, "thickness": 6})).unwrap();
        let cmds: Vec<&str> = h.0.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(cmds, ["sketch.create", "sketch.line", "sketch.circle.center", "sketch.finish", "solid.extrude"]);
        assert_eq!(h.0[1].1["closed"], json!(true));
        assert_eq!(out["pitch_diameter_mm"], json!(36.0));
        assert_eq!(h.0[4].1["distance"], json!(6.0));
    }

    #[test]
    fn bad_input_issues_no_commands() {
        for p in [json!({"teeth": 3}), json!({"plane": "QQ"}), json!({"bore": 1000}), json!({"thickness": -1}), json!({"module": "x"})] {
            let mut h = Fake::default();
            assert!(build(&mut h, Kind::Spur, &p).is_err(), "{p}");
            assert!(h.0.is_empty());
        }
    }

    #[test]
    fn helical_sweeps_along_the_axis_with_twist() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Helical, &json!({"teeth": 20, "module": 2, "helix_angle": 30, "thickness": 12})).unwrap();
        let cmds: Vec<&str> = h.0.iter().map(|(c, _)| c.as_str()).collect();
        assert_eq!(cmds, ["sketch.create", "sketch.line", "sketch.finish", "sketch.create", "sketch.line", "sketch.finish", "solid.sweep"]);
        // XY profile: path drawn on XZ, where world +Z is sketch -y.
        assert_eq!(h.0[3].1["plane"], json!("XZ"));
        assert_eq!(h.0[4].1["points"], json!([[0.0, 0.0], [0.0, -12.0]]));
        let sweep = &h.0[6].1;
        assert_eq!(sweep["sketch"], h.0[0].1["name"]);
        assert_eq!(sweep["path_sketch"], h.0[3].1["name"]);
        let r = 20.0 / 30f64.to_radians().cos();
        let want = (12.0 * 30f64.to_radians().tan() / r).to_degrees();
        assert!((out["twist_deg"].as_f64().unwrap() - want).abs() < 1e-9);
        assert_eq!(sweep["twist"], json!(format!("{want:.6} deg")));

        let mut h = Fake::default();
        let out = build(&mut h, Kind::Helical, &json!({"hand": "left", "plane": "YZ", "thickness": 12})).unwrap();
        assert!(out["twist_deg"].as_f64().unwrap() < 0.0);
        assert_eq!(h.0[4].1["points"], json!([[0.0, 0.0], [12.0, 0.0]]));
    }

    #[test]
    fn helical_refuses_bad_helix_and_hand() {
        for p in [json!({"helix_angle": 0}), json!({"helix_angle": 50}), json!({"hand": "up"})] {
            let mut h = Fake::default();
            assert!(build(&mut h, Kind::Helical, &p).is_err(), "{p}");
            assert!(h.0.is_empty());
        }
    }

    fn names(h: &Fake) -> Vec<&str> {
        h.0.iter().map(|(c, _)| c.as_str()).collect()
    }

    #[test]
    fn herringbone_sweeps_both_halves_out_from_the_middle_with_opposite_twists() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Herringbone, &json!({"thickness": 20, "helix_angle": 30, "bore": 6})).unwrap();
        assert_eq!(
            names(&h),
            [
                "sketch.create", "sketch.line", "sketch.circle.center", "sketch.finish",
                "sketch.create", "sketch.line", "sketch.circle.center", "sketch.finish",
                "sketch.create", "sketch.line", "sketch.line", "sketch.finish",
                "solid.sweep", "solid.sweep",
            ]
        );
        assert_eq!(h.0[0].1["offset"], json!(10.0));
        assert_eq!(h.0[4].1["offset"], json!(10.0));
        assert_eq!(h.0[9].1["points"], json!([[0.0, -10.0], [0.0, -20.0]]));
        assert_eq!(h.0[10].1["points"], json!([[0.0, -10.0], [0.0, 0.0]]));
        let (up, down) = (&h.0[12].1, &h.0[13].1);
        assert_eq!((up["operation"].clone(), down["operation"].clone()), (json!("new"), json!("join")));
        assert_eq!(down["targets"], json!([up["body_name"].clone()]));
        assert_ne!(up["sketch"], down["sketch"]);
        let t = out["twist_each_half_deg"].as_f64().unwrap();
        assert_eq!(up["twist"], json!(format!("{t:.6} deg")));
        assert_eq!(down["twist"], json!(format!("{:.6} deg", -t)));
    }

    #[test]
    fn bevel_sweeps_towards_the_apex_and_bores_only_itself() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Bevel, &json!({"teeth": 20, "mate_teeth": 40, "bore": 8})).unwrap();
        assert_eq!(
            names(&h),
            [
                "sketch.create", "sketch.line", "sketch.finish",
                "sketch.create", "sketch.line", "sketch.finish",
                "solid.sweep",
                "sketch.create", "sketch.circle.center", "sketch.finish", "solid.extrude",
            ]
        );
        assert_eq!(h.0[6].1["scale"], json!("0.666667"));
        assert!(h.0[6].1.get("twist").is_none());
        let cut = &h.0[10].1;
        assert_eq!((cut["operation"].clone(), cut["targets"].clone()), (json!("cut"), json!([out["body"].clone()])));
        assert!((out["pitch_angle_deg"].as_f64().unwrap() - 0.5f64.atan().to_degrees()).abs() < 1e-9);
        // The mate is the other half of the 90-degree pair.
        let mut h2 = Fake::default();
        let mate = build(&mut h2, Kind::Bevel, &json!({"teeth": 40, "mate_teeth": 20})).unwrap();
        let sum = out["pitch_angle_deg"].as_f64().unwrap() + mate["pitch_angle_deg"].as_f64().unwrap();
        assert!((sum - 90.0).abs() < 1e-9);
        assert!((out["cone_distance_mm"].as_f64().unwrap() - mate["cone_distance_mm"].as_f64().unwrap()).abs() < 1e-9);
    }

    #[test]
    fn long_worms_use_one_helical_feature() {
        let mut h = Fake::default();
        let lead = PI * 2.0;
        let out = build(&mut h, Kind::Worm, &json!({"length": 10.0 * lead, "hand":"left", "plane":"XZ", "bore":4})).unwrap();
        assert_eq!(out["sections"], 1);
        let coils: Vec<_> = h.0.iter().filter(|(op,_)| op == "solid.coil").collect();
        assert_eq!(coils.len(), 1);
        assert!(coils[0].1["revolutions"].as_f64().unwrap() > 10.0);
        assert_eq!(coils[0].1["operation"], "cut");
        assert_eq!(coils[0].1["axis"], "Y");
        assert_eq!(coils[0].1["clockwise"], true);
        assert_eq!(h.0.last().unwrap().1["targets"], json!([out["body"]]));
        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Worm, &json!({"length": 41.0 * lead})).is_err());
        assert!(h.0.is_empty());
    }

    #[test]
    fn worm_wheel_is_a_helical_gear_at_the_worm_lead_angle() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::WormWheel, &json!({"teeth": 30, "starts": 2, "diameter_factor": 10})).unwrap();
        assert_eq!(names(&h).last(), Some(&"solid.sweep"));
        assert!((out["helix_angle_deg"].as_f64().unwrap() - 0.2f64.atan().to_degrees()).abs() < 1e-9);
        assert!((out["pitch_diameter_mm"].as_f64().unwrap() - 60.0).abs() < 1e-9);
        assert!((out["centre_distance_mm"].as_f64().unwrap() - 40.0).abs() < 1e-9);
        assert_eq!(out["ratio"], json!(15.0));
    }

    #[test]
    fn rack_builds_the_bar_and_a_meshing_pinion() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Rack, &json!({"teeth": 12, "pinion_teeth": 18, "pinion_bore": 6, "thickness": 8})).unwrap();
        assert_eq!(
            names(&h),
            [
                "sketch.create", "sketch.line", "sketch.finish", "solid.extrude",
                "sketch.create", "sketch.line", "sketch.circle.center", "sketch.finish", "solid.extrude",
            ]
        );
        assert_eq!(h.0[3].1["body_name"], out["body"]);
        assert_eq!(h.0[8].1["body_name"], out["pinion"]["body"]);
        assert_eq!(h.0[8].1["operation"], json!("new"));
        // The pinion sits over rack tooth 6, its centre one pitch radius above the pitch line.
        let centre = [6.5 * 2.0 * PI, 18.0];
        assert_eq!(h.0[6].1["center"], json!([round(centre[0]), round(centre[1])]));
        assert!((out["pinion"]["rack_travel_per_turn_mm"].as_f64().unwrap() - 36.0 * PI).abs() < 1e-9);

        let mut h = Fake::default();
        let out = build(&mut h, Kind::Rack, &json!({"pinion_teeth": 0})).unwrap();
        assert_eq!(names(&h), ["sketch.create", "sketch.line", "sketch.finish", "solid.extrude"]);
        assert!(out.get("pinion").is_none());
    }

    #[test]
    fn rack_refuses_bad_input_before_any_command() {
        for p in [json!({"teeth": 0}), json!({"pinion_teeth": 3}), json!({"pinion_bore": 100}), json!({"back": -1})] {
            let mut h = Fake::default();
            assert!(build(&mut h, Kind::Rack, &p).is_err(), "{p}");
            assert!(h.0.is_empty(), "{p}");
        }
    }

    #[test]
    fn hypoid_members_are_twisted_cone_sweeps_of_opposite_hand() {
        let mut hg = Fake::default();
        let g = build(&mut hg, Kind::Hypoid, &json!({"member": "gear", "bore": 10})).unwrap();
        let mut hp = Fake::default();
        let p = build(&mut hp, Kind::Hypoid, &json!({"member": "pinion"})).unwrap();
        for h in [&hg, &hp] {
            let sweep = h.0.iter().find(|(c, _)| c == "solid.sweep").map(|(_, a)| a).unwrap();
            assert!(sweep.get("scale").is_some() && sweep.get("twist").is_some());
        }
        assert_eq!((g["hand"].clone(), p["hand"].clone()), (json!("right"), json!("left")));
        assert!(g["twist_deg"].as_f64().unwrap() > 0.0 && p["twist_deg"].as_f64().unwrap() < 0.0);
        assert_eq!(g["pinion"], p["pinion"]);
        assert_eq!(names(&hg).last(), Some(&"solid.extrude"), "bore cut");
        assert!(p["pinion"]["spiral_angle_deg"].as_f64().unwrap() > p["gear"]["spiral_angle_deg"].as_f64().unwrap());

        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Hypoid, &json!({"member": "both"})).is_err());
        assert!(build(&mut h, Kind::Hypoid, &json!({"offset": 50})).is_err());
        assert!(h.0.is_empty());
    }

    #[test]
    fn internal_is_a_ring_sketch_extruded() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Internal, &json!({"teeth": 60, "pinion_teeth": 50})).unwrap();
        assert_eq!(names(&h), ["sketch.create", "sketch.line", "sketch.circle.center", "sketch.finish", "solid.extrude"]);
        assert_eq!(h.0[2].1["diameter"], json!(2.0 * (62.5 + 6.0)));
        assert_eq!(out["inner_diameter_mm"], json!(116.0));
        assert_eq!(out["warnings"].as_array().unwrap().len(), 1, "50 in 60 is too close");
        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Internal, &json!({"teeth": 6})).is_err());
        assert!(h.0.is_empty());
    }

    #[test]
    fn planetary_builds_sun_planets_and_ring_as_separate_bodies() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Planetary, &json!({"sun_teeth": 12, "planet_teeth": 18, "planets": 3, "planet_bore": 5})).unwrap();
        let extrudes: Vec<&Value> = h.0.iter().filter(|(c, _)| c == "solid.extrude").map(|(_, a)| a).collect();
        assert_eq!(extrudes.len(), 5);
        assert!(extrudes.iter().all(|e| e["operation"] == json!("new")));
        assert_eq!(out["ring_teeth"], json!(48));
        assert_eq!(out["ratio_ring_fixed"], json!(5.0));
        // Each planet's bore sits at its centre.
        let bores: Vec<&Value> = h.0.iter().filter(|(c, _)| c == "sketch.circle.center").map(|(_, a)| a).collect();
        assert_eq!(bores.len(), 4, "three planet bores and the ring's outer circle");
        assert_eq!(bores[0]["center"], json!([30.0, 0.0]));
        assert_eq!(out["planet_centres_mm"][0], json!([30.0, 0.0]));

        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Planetary, &json!({"planets": 7})).is_err());
        assert!(h.0.is_empty());
    }

    #[test]
    fn cycloidal_builds_a_placed_pair() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Cycloidal, &json!({"teeth": 60, "mate_teeth": 10, "module": 1, "mate_bore": 2})).unwrap();
        assert_eq!(out["bodies"].as_array().unwrap().len(), 2);
        assert_eq!(out["centre_distance_mm"], json!(35.0));
        let mate_bore = h.0.iter().find(|(c, _)| c == "sketch.circle.center").map(|(_, a)| a).unwrap();
        assert_eq!(mate_bore["center"], json!([35.0, 0.0]));
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Cycloidal, &json!({"build": "gear"})).unwrap();
        assert_eq!(out["bodies"].as_array().unwrap().len(), 1);
        // Equal gears get distinct body names.
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Cycloidal, &json!({"teeth": 20, "mate_teeth": 20})).unwrap();
        assert_ne!(out["bodies"][0], out["bodies"][1]);
    }

    #[test]
    fn cycloidal_drive_builds_disc_with_holes_and_housing() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::CycloidalDrive, &json!({"disc_bore": 10, "output_holes": 6, "output_pin_diameter": 4, "output_circle_diameter": 34})).unwrap();
        assert_eq!(out["ratio"], json!(11.0));
        let holes: Vec<&Value> = h.0.iter().filter(|(c, a)| c == "sketch.circle.center" && a["diameter"] == json!(7.0)).map(|(_, a)| a).collect();
        assert_eq!(holes.len(), 6);
        assert_eq!(holes[0]["center"], json!([18.5, 0.0]), "on the disc's centre, which is offset by e");
        let extrudes = h.0.iter().filter(|(c, _)| c == "solid.extrude").count();
        assert_eq!(extrudes, 2);
        // Holes that cannot fit are refused before anything is built.
        let mut h = Fake::default();
        assert!(build(&mut h, Kind::CycloidalDrive, &json!({"output_holes": 20, "output_circle_diameter": 34})).is_err());
        assert!(build(&mut h, Kind::CycloidalDrive, &json!({"eccentricity": 10})).is_err());
        assert!(h.0.is_empty());
    }

    #[test]
    fn crowned_spur_is_a_loft_of_thinner_end_sections() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Spur, &json!({"teeth": 20, "thickness": 12, "crowning": 0.05, "root_fillet": 0.38})).unwrap();
        let loft = h.0.iter().find(|(c, _)| c == "solid.loft").map(|(_, a)| a).unwrap();
        assert_eq!(loft["sections"].as_array().unwrap().len(), 7);
        assert!(h.0.iter().all(|(c, _)| c != "solid.extrude"));
        // Sections sit at even heights through the face width.
        let offsets: Vec<f64> = h.0.iter().filter(|(c, _)| c == "sketch.create").map(|(_, a)| a["offset"].as_f64().unwrap_or(0.0)).collect();
        assert_eq!(offsets, [0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0]);
        // The end sections' teeth are thinner than the middle's: compare a tooth flank point.
        let lines: Vec<&Value> = h.0.iter().filter(|(c, _)| c == "sketch.line").map(|(_, a)| a).collect();
        let angle = |v: &Value, i: usize| v["points"][i][1].as_f64().unwrap().atan2(v["points"][i][0].as_f64().unwrap());
        let i = 10;
        // Tooth 0's first flank lies at negative angles; a thinner tooth brings it closer to 0.
        assert!(angle(lines[0], i) < 0.0);
        assert!(angle(lines[0], i) > angle(lines[3], i) + 1e-4, "end tooth is thinner than the middle");
        assert!((angle(lines[0], i) - angle(lines[6], i)).abs() < 1e-9, "both ends match");
        assert_eq!(out["crowning_mm"], json!(0.05));
        assert_eq!(out["root_fillet_mm"], json!(0.76));
        // Too much crowning is refused, by name, before anything is built.
        let mut h = Fake::default();
        assert!(matches!(build(&mut h, Kind::Spur, &json!({"crowning": 1.0})), Err(Failure::Input("crowning", _))));
        assert!(h.0.is_empty());
    }

    #[test]
    fn shift_and_undercut_advice_reach_the_reply() {
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Spur, &json!({"teeth": 10})).unwrap();
        let w = out["warnings"][0].as_str().unwrap();
        assert!(w.contains("коэффициент смещения 0.415"), "{w}");
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Spur, &json!({"teeth": 10, "profile_shift": 0.45})).unwrap();
        assert!(out["warnings"].as_array().unwrap().is_empty());
        assert!(out["centre_distance_note"].as_str().unwrap().contains("x2 = -x1"));
        assert_eq!(out["tip_diameter_mm"], json!(2.0 * (10.0 + 2.0 * 1.45)));
        // Helical takes the shift in the normal plane.
        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Helical, &json!({"profile_shift": 0.3, "tip_relief": 0.04})).is_ok());
        // A planetary set refuses a shift but takes a fillet.
        let mut h = Fake::default();
        assert!(build(&mut h, Kind::Planetary, &json!({"root_fillet": 0.38})).is_ok());
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Planetary, &json!({"profile_shift": 0.3, "root_fillet": 0.38})).unwrap();
        assert_eq!(out["ring_teeth"], json!(48), "shift is ignored for planetary sets");
        // The rack's pinion moves out with its shift.
        let mut h = Fake::default();
        let out = build(&mut h, Kind::Rack, &json!({"pinion_teeth": 10, "profile_shift": 0.5})).unwrap();
        assert!((out["pinion"]["centre_in_sketch_mm"][1].as_f64().unwrap() - 11.0).abs() < 1e-9);
    }
}

