//! Evaluates a LightGBM booster from its JSON dump (`booster.dump_model()`), so serving needs no C++ library.
//! A prediction is the sum of every tree's leaf, the boost-from-average start is already in the first tree.

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// One input value: a number (NaN when missing) or the code of a category (negative when unknown).
#[derive(Clone, Copy, Debug)]
pub enum Input {
    Number(f64),
    Category(i64),
}

enum Node {
    Leaf(f64),
    Numeric { feature: usize, threshold: f64, default_left: bool, missing: Missing, left: Box<Node>, right: Box<Node> },
    Categorical { feature: usize, set: Vec<i64>, left: Box<Node>, right: Box<Node> },
}

#[derive(Clone, Copy)]
enum Missing {
    None,
    Zero,
    NaN,
}

pub struct Booster {
    trees: Vec<Node>,
    pub features: Vec<String>,
}

impl Booster {
    pub fn from_json(dump: &Value) -> Result<Self> {
        let features = dump["feature_names"].as_array().context("feature_names")?.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        let trees = dump["tree_info"].as_array().context("tree_info")?.iter().map(|t| node(&t["tree_structure"])).collect::<Result<_>>()?;
        Ok(Self { trees, features })
    }

    pub fn predict(&self, x: &[Input]) -> f64 {
        self.trees.iter().map(|t| leaf(t, x)).sum()
    }
}

fn node(v: &Value) -> Result<Node> {
    if let Some(value) = v.get("leaf_value") {
        return Ok(Node::Leaf(value.as_f64().context("leaf_value")?));
    }
    let feature = v["split_feature"].as_u64().context("split_feature")? as usize;
    let left = Box::new(node(&v["left_child"])?);
    let right = Box::new(node(&v["right_child"])?);
    match v["decision_type"].as_str() {
        Some("<=") => Ok(Node::Numeric {
            feature,
            threshold: v["threshold"].as_f64().context("threshold")?,
            default_left: v["default_left"].as_bool().unwrap_or(true),
            missing: match v["missing_type"].as_str() {
                Some("Zero") => Missing::Zero,
                Some("NaN") => Missing::NaN,
                _ => Missing::None,
            },
            left,
            right,
        }),
        // A categorical split names the category codes that go left, joined by "||".
        Some("==") => {
            let set = v["threshold"].as_str().context("categorical threshold")?.split("||").map(|c| c.parse().context("category code")).collect::<Result<_>>()?;
            Ok(Node::Categorical { feature, set, left, right })
        }
        other => bail!("unknown decision type {other:?}"),
    }
}

fn leaf(mut n: &Node, x: &[Input]) -> f64 {
    loop {
        n = match n {
            Node::Leaf(v) => return *v,
            Node::Numeric { feature, threshold, default_left, missing, left, right } => {
                let v = match x.get(*feature) {
                    Some(Input::Number(v)) => *v,
                    _ => f64::NAN,
                };
                let is_missing = match missing {
                    Missing::NaN => v.is_nan(),
                    Missing::Zero => v.is_nan() || v == 0.0,
                    Missing::None => false,
                };
                // Without a missing type LightGBM reads NaN as zero.
                let v = if v.is_nan() { 0.0 } else { v };
                let go_left = if is_missing { *default_left } else { v <= *threshold };
                if go_left { left } else { right }
            }
            Node::Categorical { feature, set, left, right } => {
                let code = match x.get(*feature) {
                    Some(Input::Category(c)) => *c,
                    _ => -1,
                };
                if code >= 0 && set.contains(&code) { left } else { right }
            }
        };
    }
}
