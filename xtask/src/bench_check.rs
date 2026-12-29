//! Whether the benchmarks got slower (T26.11).
//!
//! CI machines differ, so one run's time, or its ratio to C, proves little: with the same
//! compiler, single ratios were up to 25% above their median, and medians of five runs
//! within 5% of each other. There are two checks:
//!
//! - `--base REV`, for a pull request: benchmarks that look slower than
//!   `tests/bench/baseline.json` are built with REV's compiler too, and both are timed in
//!   turns on this machine.
//! - `--history DIR`, for `main`: the median of this run and the earlier ones in DIR against
//!   the baseline, which also finds many small losses that add up.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::run;

/// How much slower a benchmark may get.
const LIMIT: f64 = 1.10;

/// How many runs a median needs.
pub const RUNS: usize = 5;

/// Lynx's time (LLVM) divided by C's, by benchmark.
pub type Ratios = BTreeMap<String, f64>;

pub struct Baseline {
    ratios: Ratios,
    /// Benchmarks whose ratio varies too much between machines for `LIMIT`, even as a
    /// median: only for `check_history`.
    limits: Ratios,
}

impl Baseline {
    pub fn read(suite: &Path) -> Result<Baseline, String> {
        let json = read_json(&suite.join("baseline.json"))?;
        let ratios = numbers(&json["ratio_to_c"]);
        if ratios.is_empty() {
            return Err("tests/bench/baseline.json has no `ratio_to_c`".into());
        }
        Ok(Baseline {
            ratios,
            limits: numbers(&json["limits"]),
        })
    }

    /// The benchmarks that look slower in one run, and are worth timing against the base.
    pub fn suspects(&self, now: &Ratios) -> Vec<String> {
        let slower = self.over(now, |_| LIMIT);
        slower.into_iter().map(|(name, _)| name).collect()
    }

    fn slower(&self, medians: &Ratios) -> Vec<(String, f64)> {
        self.over(medians, |name| {
            self.limits.get(name).copied().unwrap_or(LIMIT)
        })
    }

    /// The benchmarks whose ratio is over the limit, with how many times the baseline it
    /// is. New benchmarks, without a baseline, are never over it.
    fn over(&self, now: &Ratios, limit: impl Fn(&str) -> f64) -> Vec<(String, f64)> {
        now.iter()
            .filter_map(|(name, ratio)| {
                let times = ratio / self.ratios.get(name)?;
                (times > limit(name)).then(|| (name.clone(), times))
            })
            .collect()
    }
}

/// Checks the median of this run and the newest earlier ones.
pub fn check_history(baseline: &Baseline, now: &Ratios, dir: &Path) -> Result<(), String> {
    let mut files = Vec::new();
    json_files(dir, &mut files)?;
    let mut runs = vec![now.clone()];
    for file in files.iter().take(RUNS - 1) {
        runs.push(ratios(&read_json(file)?));
    }
    if runs.len() < RUNS {
        println!(
            "note: only {} of the {RUNS} runs a median needs: not compared with the baseline",
            runs.len()
        );
        return Ok(());
    }
    let slower = baseline.slower(&medians(&runs));
    if slower.is_empty() {
        println!("the medians of {RUNS} runs are within the limits of tests/bench/baseline.json");
        return Ok(());
    }
    Err(format!(
        "slower than tests/bench/baseline.json, as the median of {RUNS} runs: {}. Make it \
         faster again, or update the baseline and say why",
        show(&slower)
    ))
}

/// Judges the times of this compiler divided by the base's, several for each benchmark.
pub fn check_base(times: &BTreeMap<String, Vec<f64>>) -> Result<(), String> {
    let slower: Vec<(String, f64)> = times
        .iter()
        .map(|(name, ratios)| (name.clone(), median(ratios.clone())))
        .filter(|(_, ratio)| *ratio > LIMIT)
        .collect();
    if slower.is_empty() {
        return Ok(());
    }
    Err(format!(
        "slower than with the base's compiler, on this machine: {}",
        show(&slower)
    ))
}

/// Builds the compiler of a commit in a worktree of its own, `target/bench-base`, which
/// stays for the next time.
pub fn build_base(root: &Path, revision: &str) -> Result<PathBuf, String> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "--end-of-options"])
        .arg(format!("{revision}^{{commit}}"))
        .current_dir(root)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("there is no commit `{revision}`"));
    }
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let tree = root.join("target/bench-base");
    let git = |dir: &Path, args: &[&str]| run(Command::new("git").args(args).current_dir(dir));
    if tree.join(".git").exists() {
        git(
            &tree,
            &["checkout", "--quiet", "--detach", "--force", &commit],
        )?;
    } else {
        // Forgets a worktree that `cargo clean` deleted.
        git(root, &["worktree", "prune"])?;
        run(Command::new("git")
            .args(["worktree", "add", "--quiet", "--detach"])
            .arg(&tree)
            .arg(&commit)
            .current_dir(root))?;
    }
    git(
        &tree,
        &["submodule", "--quiet", "update", "--init", "--depth", "1"],
    )?;
    run(Command::new("cargo")
        .args(["build", "--release", "-p", "lynxc", "--target-dir"])
        .arg(tree.join("target"))
        .current_dir(&tree))?;
    Ok(tree
        .join("target/release/lynxc")
        .with_extension(std::env::consts::EXE_EXTENSION))
}

/// The ratios in a file that `--json` wrote.
fn ratios(json: &Value) -> Ratios {
    let mut out = Ratios::new();
    for (name, times) in json["benchmarks"].as_object().into_iter().flatten() {
        if let (Some(lynx), Some(c)) = (times["Lynx (LLVM)"].as_f64(), times["C"].as_f64()) {
            out.insert(name.clone(), lynx / c);
        }
    }
    out
}

/// Each benchmark's median. One that is not in every run is left out.
fn medians(runs: &[Ratios]) -> Ratios {
    runs[0]
        .keys()
        .filter_map(|name| {
            let values: Option<Vec<f64>> = runs.iter().map(|r| r.get(name).copied()).collect();
            Some((name.clone(), median(values?)))
        })
        .collect()
}

pub fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn show(slower: &[(String, f64)]) -> String {
    let names: Vec<String> = slower
        .iter()
        .map(|(name, times)| format!("{name} ({:+.0}%)", (times - 1.0) * 100.0))
        .collect();
    names.join(", ")
}

fn read_json(path: &Path) -> Result<Value, String> {
    let shown = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| shown(&e))?;
    serde_json::from_str(&text).map_err(|e| shown(&e))
}

fn numbers(json: &Value) -> Ratios {
    json.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_f64()?)))
        .collect()
}

/// The JSON files in a directory and below it.
fn json_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            json_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "json") {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(pairs: &[(&str, f64)]) -> Ratios {
        pairs.iter().map(|(n, r)| (n.to_string(), *r)).collect()
    }

    fn baseline() -> Baseline {
        Baseline {
            ratios: of(&[("lists", 1.4), ("threads", 1.0)]),
            limits: of(&[("threads", 1.3)]),
        }
    }

    #[test]
    fn only_ratios_over_their_limit_are_slower() {
        let slower = |pairs: &[(&str, f64)]| -> Vec<String> {
            let found = baseline().slower(&of(pairs));
            found.into_iter().map(|(name, _)| name).collect()
        };
        assert!(slower(&[("lists", 1.5), ("threads", 1.25), ("new", 9.0)]).is_empty());
        assert_eq!(slower(&[("lists", 1.6), ("threads", 1.25)]), ["lists"]);
        assert_eq!(slower(&[("lists", 1.0), ("threads", 1.35)]), ["threads"]);
        // On one machine, no benchmark needs a higher limit.
        let suspects = baseline().suspects(&of(&[("lists", 1.5), ("threads", 1.25)]));
        assert_eq!(suspects, ["threads"]);
    }

    #[test]
    fn one_slow_run_does_not_move_the_median_and_three_do() {
        let runs = |values: [f64; 5]| values.map(|v| of(&[("lists", v)]));
        let slower = |values| baseline().slower(&medians(&runs(values)));
        assert!(slower([2.0, 1.4, 1.41, 1.39, 1.4]).is_empty());
        let found = slower([2.0, 1.4, 2.1, 1.39, 1.96]);
        assert_eq!(show(&found), "lists (+40%)");
    }

    #[test]
    fn a_benchmark_missing_from_a_run_has_no_median() {
        let runs = [of(&[("lists", 1.0), ("new", 1.0)]), of(&[("lists", 2.0)])];
        assert_eq!(medians(&runs).into_keys().collect::<Vec<_>>(), ["lists"]);
    }

    #[test]
    fn the_base_check_takes_the_median() {
        let times = |values: &[f64]| BTreeMap::from([("lists".to_string(), values.to_vec())]);
        assert!(check_base(&times(&[1.3, 1.0, 1.02, 0.99, 1.4])).is_ok());
        let error = check_base(&times(&[1.3, 1.25, 1.02, 1.2, 1.4])).unwrap_err();
        assert!(error.ends_with("lists (+25%)"), "{error}");
    }

    #[test]
    fn ratios_come_from_the_json_that_bench_writes() {
        let json = r#"{ "benchmarks": {
            "lists": { "Lynx (LLVM)": 10.5, "Lynx (C)": 20.0, "C": 7.0 },
            "alone": { "Lynx (LLVM)": 1.0 } } }"#;
        assert_eq!(
            ratios(&serde_json::from_str(json).unwrap()),
            of(&[("lists", 1.5)])
        );
    }

    #[test]
    fn every_benchmark_has_a_baseline() {
        let suite = crate::repo_root().join("tests/bench");
        let baseline = Baseline::read(&suite).unwrap();
        for entry in std::fs::read_dir(&suite).unwrap() {
            let path = entry.unwrap().path();
            if path.join("main.lynx").is_file() {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                assert!(baseline.ratios.contains_key(&name), "{name}");
            }
        }
    }
}
