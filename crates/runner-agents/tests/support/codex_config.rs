//! The Codex fixture's effective config with a saved trust decision for the project.

use std::fs;
use std::path::Path;

use toml::{Table, Value};

pub(super) fn effective(directory: &Path, project: &Path) -> Table {
    let home = fs::read_to_string(directory.join("codex-home-path")).unwrap();
    let mut config = read(&Path::new(&home).join("config.toml"));
    let trust = Table::from_iter([("trust_level".into(), Value::String("trusted".into()))]);
    let projects = Table::from_iter([(project.to_str().unwrap().into(), Value::Table(trust))]);
    config.insert("projects".into(), Value::Table(projects));

    let args: Vec<String> =
        serde_json::from_slice(&fs::read(directory.join("codex-launch-options.json")).unwrap())
            .unwrap();
    let mut flags = Table::new();
    for pair in args.chunks(2) {
        assert_eq!(pair[0], "-c");
        merge(&mut flags, toml::from_str(&pair[1]).unwrap());
    }

    let mut discovery = config.clone();
    merge(&mut discovery, flags.clone());
    let projects = discovery["projects"].as_table().unwrap();
    for path in [project, directory] {
        let trust = projects
            .get(path.to_str().unwrap())
            .unwrap_or(&projects[project.to_str().unwrap()]);
        if trust["trust_level"].as_str() == Some("trusted") {
            merge(&mut config, read(&path.join(".codex/config.toml")));
        }
    }
    merge(&mut config, flags);
    config
}

fn read(path: &Path) -> Table {
    toml::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn merge(base: &mut Table, overlay: Table) {
    for (key, value) in overlay {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(existing)), Value::Table(added)) => merge(existing, added),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}
