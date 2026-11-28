use std::{env, fmt::Write as _, fs, path::Path};

fn main() {
    let manifest = "package/plugin.json";
    println!("cargo:rerun-if-changed={manifest}");
    let schema: serde_json::Value = serde_json::from_slice(&fs::read(manifest).unwrap()).unwrap();
    let mut source = String::from("fn field_help(entry: &str, field: &str) -> Option<(&'static str, &'static str)> { match (entry, field) {\n");
    for entry in schema["runtime"]["entries"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        for (key, field) in entry["input_schema"]["properties"].as_object().unwrap() {
            let title = field["title"].as_str().unwrap();
            let help = field["description"].as_str().filter(|s| !s.is_empty()).expect("field needs a tooltip");
            writeln!(source, "({name:?}, {key:?}) => Some(({title:?}, {help:?})),").unwrap();
        }
    }
    source.push_str("_ => None, } }");
    source.push_str("\nfn calculated_fields(entry: &str) -> &'static [&'static str] { match entry {\n");
    for entry in schema["runtime"]["entries"].as_array().unwrap() {
        let name = entry["name"].as_str().unwrap();
        let fields: Vec<_> = entry["input_schema"]["properties"].as_object().unwrap()
            .keys().filter_map(|key| key.strip_prefix("calc_")).collect();
        writeln!(source, "{name:?} => &{fields:?},").unwrap();
    }
    source.push_str("_ => &[], } }");
    fs::write(Path::new(&env::var_os("OUT_DIR").unwrap()).join("field_help.rs"), source).unwrap();
}
