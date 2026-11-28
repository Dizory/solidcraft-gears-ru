//! Generates the command artwork in the SolidCraft 64-unit modelling palette.
use std::f64::consts::TAU;
use std::fmt::Write;
use std::{fs, io, path::Path};

const INK: &str = "#34465b";
const TOP: &str = "#e2e8ef";
const SIDE: &str = "#8e9faf";
const BLUE: &str = "#b9ddf8";
const FLANK: &str = "#328bd3";
const DEEP: &str = "#236ead";

#[derive(Default)]
struct Icon(String);

impl Icon {
    fn face(&mut self, d: &str, fill: &str) {
        writeln!(self.0, r#"  <path d="{d}" fill="{fill}" fill-rule="evenodd" stroke="{INK}" stroke-width="2.55" stroke-linecap="round" stroke-linejoin="round"/>"#).unwrap();
    }
    fn line(&mut self, d: &str) {
        self.face(d, "none");
    }
    fn save(self, dir: &Path, name: &str) -> io::Result<()> {
        fs::write(
            dir.join(format!("{name}.svg")),
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">\n{}</svg>\n",
                self.0
            ),
        )
    }
}

// Two half-ellipses form a closed path usable either as a face or as its bore.
fn oval(x: f64, y: f64, rx: f64, ry: f64) -> String {
    format!(
        "M{:.2} {y:.2} A{rx:.2} {ry:.2} 0 1 0 {:.2} {y:.2} A{rx:.2} {ry:.2} 0 1 0 {:.2} {y:.2} Z",
        x - rx,
        x + rx,
        x - rx
    )
}

fn tooth_points(x: f64, y: f64, r: f64, aspect: f64, count: usize) -> Vec<(f64, f64)> {
    let mut points = Vec::with_capacity(count * 4);
    for i in 0..count {
        for (step, radius) in [(0.0, 0.78), (0.18, 1.0), (0.56, 1.0), (0.74, 0.78)] {
            let a = TAU * (i as f64 + step) / count as f64;
            points.push((x + r * radius * a.cos(), y + r * radius * aspect * a.sin()));
        }
    }
    points
}

fn outline(points: &[(f64, f64)]) -> String {
    let mut path = String::new();
    for &(x, y) in points {
        let op = if path.is_empty() { "M" } else { " L" };
        write!(path, "{op}{x:.2} {y:.2}").unwrap();
    }
    path.push_str(" Z");
    path
}

fn teeth(x: f64, y: f64, r: f64, aspect: f64, count: usize) -> String {
    outline(&tooth_points(x, y, r, aspect, count))
}

fn wheel(
    icon: &mut Icon,
    centre: (f64, f64),
    r: f64,
    aspect: f64,
    depth: f64,
    count: usize,
    face: &str,
) {
    let (x, y) = centre;
    let points = tooth_points(x, y, r, aspect, count);
    // Draw the visible walls from back to front before adding the upper face.
    let mut walls: Vec<_> = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .filter(|(a, b)| b.0 < a.0)
        .collect();
    walls.sort_by(|(a, b), (c, d)| (a.1 + b.1).total_cmp(&(c.1 + d.1)));
    for (&(x1, y1), &(x2, y2)) in walls {
        let wall = if face == TOP {
            SIDE
        } else if y1 > y2 {
            DEEP
        } else {
            FLANK
        };
        icon.face(
            &format!(
                "M{x1:.2} {y1:.2} L{x2:.2} {y2:.2} L{x2:.2} {:.2} L{x1:.2} {:.2} Z",
                y2 + depth,
                y1 + depth
            ),
            wall,
        );
    }
    icon.face(&outline(&points), face);
    icon.face(&oval(x, y, r * 0.24, r * 0.24 * aspect), SIDE);
}

fn drum(icon: &mut Icon, chevrons: bool, cone: bool, spiral: bool) {
    let (rx, ry) = if cone { (13.0, 6.5) } else { (23.0, 11.5) };
    let (left, right) = (32.0 - rx, 32.0 + rx);
    icon.face(
        &format!("M{left} 18 A{rx} {ry} 0 0 1 {right} 18 L57 43 A25 12.5 0 0 1 7 43 Z"),
        FLANK,
    );
    let grooves = if chevrons {
        [
            "M17 27 L24 38 L17 49",
            "M30 29 L38 42 L32 55",
            "M43 27 L51 37 L45 52",
        ]
    } else if spiral {
        [
            "M22 21 Q25 37 10 48",
            "M31 24 Q37 42 23 55",
            "M42 21 Q50 38 40 54",
        ]
    } else if cone {
        ["M23 22 L14 51", "M32 24 L32 55", "M41 22 L50 51"]
    } else {
        [
            "M23 28 Q21 38 10 48",
            "M37 29 Q35 42 22 54",
            "M50 25 Q49 41 38 55",
        ]
    };
    for line in grooves {
        icon.line(line);
    }
    icon.face(&oval(32.0, 18.0, rx, ry), TOP);
    icon.face(&oval(32.0, 18.0, rx * 0.34, ry * 0.34), SIDE);
}

fn screw(icon: &mut Icon, x: f64, y: f64, scale: f64) {
    let point = |p: (f64, f64)| format!("{:.2} {:.2}", x + scale * p.0, y + scale * p.1);
    // Shaft ends show the axis; each inclined tooth has a lit crest and a blue flank.
    let polygon = |points: &[(f64, f64)]| {
        let coords: Vec<_> = points.iter().copied().map(point).collect();
        format!("M{} Z", coords.join(" L"))
    };
    icon.face(
        &polygon(&[
            (0., 16.),
            (46., 3.),
            (52., 7.),
            (52., 13.),
            (6., 27.),
            (0., 23.),
        ]),
        TOP,
    );
    for i in (0..3).rev() {
        let a = 7. + i as f64 * 11.;
        let b = 7. - i as f64 * 3.;
        icon.face(
            &polygon(&[
                (a, b),
                (a + 5., b - 2.),
                (a + 13., b + 16.),
                (a + 8., b + 21.),
                (a + 4., b + 19.),
                (a - 3., b + 5.),
            ]),
            FLANK,
        );
        icon.line(&format!("M{} L{}", point((a, b)), point((a + 8., b + 18.))));
    }
}

fn draw(name: &str) -> Icon {
    let mut icon = Icon::default();
    match name {
        "spur-pair" => {
            wheel(&mut icon, (40., 20.), 17., 0.70, 6., 8, TOP);
            wheel(&mut icon, (24., 37.), 21., 0.70, 7., 9, BLUE);
        }
        "spur" => wheel(&mut icon, (32., 26.), 26., 0.65, 11., 9, BLUE),
        "helical" | "herringbone" | "bevel" | "hypoid" => drum(
            &mut icon,
            name == "herringbone",
            matches!(name, "bevel" | "hypoid"),
            name == "hypoid",
        ),
        "worm" => screw(&mut icon, 5., 17., 1.),
        "worm-wheel" => {
            wheel(&mut icon, (32., 38.), 22., 0.68, 6., 9, BLUE);
            screw(&mut icon, 10., 5., 0.76);
        }
        "rack" => {
            wheel(&mut icon, (32., 21.), 16., 0.89, 3., 8, TOP);
            icon.face("M6 42 L11 42 L14 36 L18 36 L20 42 L25 42 L28 36 L32 36 L34 42 L39 42 L42 36 L46 36 L48 42 L54 42 L58 39 L58 49 L53 54 L6 54 Z", BLUE);
            icon.face("M6 49 L53 49 L58 44 L58 50 L53 55 L6 55 Z", FLANK);
        }
        "internal" => {
            icon.face("M6 27 A26 16 0 0 1 58 27 L58 36 A26 16 0 0 1 6 36 Z", FLANK);
            icon.face(&oval(32., 27., 26., 16.), BLUE);
            icon.face(&teeth(32., 27., 18., 0.62, 8), SIDE);
            icon.face(&teeth(32., 29., 13., 0.53, 8), "#ffffff");
        }
        "planetary" => {
            icon.face(&oval(32., 32., 25., 25.), TOP);
            icon.face(&oval(32., 32., 20., 20.), SIDE);
            for (x, y) in [(32., 18.), (19., 39.), (45., 39.)] {
                icon.face(&teeth(x, y, 7.8, 1., 6), TOP);
                icon.face(&oval(x, y, 1.5, 1.5), INK);
            }
            icon.face(&teeth(32., 32., 9., 1., 6), BLUE);
        }
        "cycloidal" => {
            let gear = gears::gear::CycloidalGear {
                teeth: 10,
                mate_teeth: 6,
                module: 1.0,
                backlash: 0.05,
                flank_points: 4,
            };
            let (large, small) = gear.pair().expect("valid cycloidal icon geometry");
            let project = |x: f64, y: f64| (23.0 + 2.95 * x + 2.0 * y, 37.0 - 2.0 * x + 2.95 * y);
            for ((profile, [x, y]), face, bore) in [(small, TOP, 2.4), (large, BLUE, 4.3)] {
                let points: Vec<_> = profile.iter().map(|p| project(p[0], p[1])).collect();
                let (cx, cy) = project(x, y);
                icon.face(&outline(&points), face);
                icon.face(&oval(cx, cy, bore, bore), SIDE);
            }
        }
        "cycloidal-drive" => {
            icon.face(&oval(32., 32., 25., 25.), TOP);
            let mut disc = String::new();
            for i in 0..96 {
                let a = TAU * i as f64 / 96.;
                let r = 14.0 + 2.1 * (5. * a).cos();
                let op = if i == 0 { "M" } else { " L" };
                write!(
                    disc,
                    "{op}{:.2} {:.2}",
                    34. + r * a.cos(),
                    32. + r * a.sin()
                )
                .unwrap();
            }
            disc.push_str(" Z");
            icon.face(&disc, BLUE);
            icon.face(&oval(34., 32., 4.6, 4.6), SIDE);
            for i in 0..6 {
                let a = TAU * i as f64 / 6.;
                icon.face(
                    &oval(32. + 20. * a.cos(), 32. + 20. * a.sin(), 2.3, 2.3),
                    SIDE,
                );
            }
        }
        _ => unreachable!("unknown gear command"),
    }
    icon
}

fn main() -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("package/icons");
    fs::create_dir_all(&dir)?;
    for name in [
        "spur-pair",
        "spur",
        "helical",
        "herringbone",
        "bevel",
        "hypoid",
        "worm",
        "worm-wheel",
        "rack",
        "internal",
        "planetary",
        "cycloidal",
        "cycloidal-drive",
    ] {
        draw(name).save(&dir, name)?;
    }
    Ok(())
}
