//! Offline shape review of Tabby v1.0.238 named split layouts. This is not a
//! launch plan: no IDs are resolved and no embedded configuration is retained.
use serde_yaml::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitLayoutReason {
    MissingToken,
    InvalidLayout,
    UnsupportedPane,
    UnrepresentableGeometry,
    UnrepresentableDepth,
    ReviewLimit,
    LiveState,
    /// Recognized local pane shapes only, not validated commands, paths or targets.
    ValidLocalLayout,
}

const MAX_PANES: usize = 16;
const MAX_DEPTH: usize = 8;

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let Value::Mapping(m) = v else { return None };
    m.get(key)
}

fn kind(node: &Value) -> Option<&str> {
    match field(node, "type")? {
        Value::String(s) => Some(s),
        _ => None,
    }
}

// includeState:false may serialize false for these optional fields. Do not
// traverse state or mistake 0, "", or an empty collection for "not present".
fn has_state(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Null | Value::Bool(false)))
}

pub(super) fn assess(options: &Value) -> SplitLayoutReason {
    use SplitLayoutReason::*;
    if !matches!(options, Value::Null | Value::Mapping(_)) {
        return InvalidLayout;
    }
    let Some(token) = field(options, "recoveryToken").filter(|x| !matches!(x, Value::Null)) else {
        return MissingToken;
    };
    if kind(token) != Some("app:split-tab") {
        return InvalidLayout;
    }
    let mut panes = 0;
    match visit(token, 0, &mut panes) {
        Ok(height) if height > MAX_DEPTH => UnrepresentableDepth,
        Ok(_) if panes >= 2 => ValidLocalLayout,
        Ok(_) => InvalidLayout,
        Err(reason) => reason,
    }
}

// Report one structural reason. Empty slots are possible when a Tabby pane
// provider cannot supply a recovery token. Never prune them into a valid tree.
fn visit(node: &Value, depth: usize, panes: &mut usize) -> Result<usize, SplitLayoutReason> {
    use SplitLayoutReason::*;
    if depth > MAX_DEPTH {
        return Err(ReviewLimit);
    }
    if has_state(field(node, "savedState")) {
        return Err(LiveState);
    }
    match kind(node) {
        Some("app:split-tab") => {
            if !matches!(field(node, "orientation"), Some(Value::String(s)) if s == "h" || s == "v") {
                return Err(InvalidLayout);
            }
            let (Some(Value::Sequence(children)), Some(Value::Sequence(ratios))) =
                (field(node, "children"), field(node, "ratios")) else { return Err(InvalidLayout) };
            if children.is_empty() || children.len() != ratios.len() {
                return Err(InvalidLayout);
            }
            if children.len() > MAX_PANES {
                return Err(ReviewLimit);
            }
            let mut weights = [0.0; MAX_PANES];
            let weights = &mut weights[..children.len()];
            for (weight, ratio) in weights.iter_mut().zip(ratios) {
                let Value::Number(n) = ratio else { return Err(InvalidLayout) };
                *weight = n.as_f64().filter(|x| x.is_finite() && *x > 0.0).ok_or(InvalidLayout)?;
            }
            let mut heights = [0; MAX_PANES];
            let heights = &mut heights[..children.len()];
            for (height, child) in heights.iter_mut().zip(children) {
                *height = visit(child, depth + 1, panes)?;
            }
            // A singleton wrapper adds no divider to the binary layout.
            minimum_binary_depth(weights, heights).ok_or(UnrepresentableGeometry)
        }
        Some("app:local-tab") => {
            let profile = field(node, "profile").ok_or(InvalidLayout)?;
            if kind(profile) != Some("local") {
                return Err(InvalidLayout);
            }
            if let Some(options) = field(profile, "options") {
                if !matches!(options, Value::Null | Value::Mapping(_)) {
                    return Err(InvalidLayout);
                }
                if has_state(field(options, "restoreFromPTYID")) {
                    return Err(LiveState);
                }
            }
            *panes += 1;
            if *panes > MAX_PANES { Err(ReviewLimit) } else { Ok(0) }
        }
        Some("") => Err(InvalidLayout),
        Some(_) => Err(UnsupportedPane),
        None if matches!(node, Value::Null) => Err(UnsupportedPane),
        None => Err(InvalidLayout),
    }
}

// Can the original order and proportions be represented by adjacent binary
// splits? Find the shallowest tree by trying every interval/cut. Limit comparisons
// use f32, the actual pane-divider storage precision (src/panes.rs).
fn minimum_binary_depth(weights: &[f64], heights: &[usize]) -> Option<usize> {
    let n = weights.len();
    let scale = weights.iter().copied().fold(0.0, f64::max);
    let mut sums = [[0.0; MAX_PANES + 1]; MAX_PANES];
    let mut depths: [[Option<usize>; MAX_PANES + 1]; MAX_PANES] = [[None; MAX_PANES + 1]; MAX_PANES];
    for i in (0..n).rev() {
        depths[i][i + 1] = Some(heights[i]);
        for j in (i + 1)..=n {
            // Scale to avoid overflow, and sum each interval independently:
            // subtracting prefix sums can erase a narrow trailing group.
            sums[i][j] = sums[i][j - 1] + weights[j - 1] / scale;
            let mut best: Option<usize> = None;
            for k in (i + 1)..j {
                if let (Some(left), Some(right)) = (depths[i][k], depths[k][j]) {
                    let cut = (sums[i][k] / sums[i][j]) as f32;
                    if (0.05..=0.95).contains(&cut) {
                        let height = 1 + left.max(right);
                        best = Some(best.map_or(height, |current| current.min(height)));
                    }
                }
            }
            if j > i + 1 {
                depths[i][j] = best;
            }
        }
    }
    depths[0][n]
}

#[cfg(test)]
mod tests {
    use super::{assess, minimum_binary_depth, SplitLayoutReason::*, MAX_DEPTH, MAX_PANES};
    use serde_yaml::{Mapping, Value};

    fn map(fields: &[(&str, Value)]) -> Value {
        Value::Mapping(fields.iter().map(|(k, v)| (Value::from(*k), v.clone())).collect::<Mapping>())
    }
    fn local() -> Value {
        map(&[("type", "app:local-tab".into()), ("profile", map(&[("type", "local".into())]))])
    }
    fn split(children: Vec<Value>, weights: &[f64], axis: &str) -> Value {
        map(&[
            ("type", "app:split-tab".into()), ("orientation", axis.into()),
            ("ratios", Value::Sequence(weights.iter().copied().map(Value::from).collect())),
            ("children", Value::Sequence(children)),
        ])
    }
    fn review(root: Value) -> super::SplitLayoutReason {
        assess(&map(&[("recoveryToken", root)]))
    }
    fn pair() -> Value { split(vec![local(), local()], &[1., 1.], "h") }

    #[test]
    fn local_shape_only_no_snapshot_or_target_needed() {
        let mut a = local();
        a["profile"]["options"] = serde_yaml::from_str("{cwd: /not-looked-up, command: not-inspected, restoreFromPTYID: false}").unwrap();
        a["savedState"] = false.into();
        a["tabCustomTitle"] = "opaque".into();
        let tree = split(vec![a.clone(), split(vec![a, local()], &[3., 7.], "v"), local()], &[2., 3., 5.], "h");
        assert_eq!(review(tree.clone()), ValidLocalLayout);
        // A unary root can contain several panes even though one pane alone
        // cannot be authored through the named-layout command.
        assert_eq!(review(split(vec![tree], &[1.], "v")), ValidLocalLayout);
        assert_eq!(review(split(vec![local()], &[1.], "h")), InvalidLayout);
    }

    #[test]
    fn unknown_panes_state_and_missing_tokens_are_not_partial_success() {
        assert_eq!(assess(&Value::Null), MissingToken);
        assert_eq!(assess(&map(&[("recoveryToken", Value::Null)])), MissingToken);
        assert_eq!(assess(&"not-options".into()), InvalidLayout);
        assert_eq!(review(local()), InvalidLayout);
        for other in [Value::Null, map(&[("type", "app:ssh-tab".into())]), map(&[("type", "plugin:tab".into())])] {
            assert_eq!(review(split(vec![local(), other], &[1., 1.], "v")), UnsupportedPane);
        }
        for live in [Value::from(0), "opaque".into(), map(&[]), Value::Sequence(Vec::new())] {
            let mut tree = pair();
            tree["children"][1]["savedState"] = live.clone();
            assert_eq!(review(tree), LiveState);
            let mut tree = pair();
            tree["children"][1]["profile"]["options"] = map(&[("restoreFromPTYID", live)]);
            assert_eq!(review(tree), LiveState);
        }
    }

    #[test]
    fn malformed_and_out_of_review_bounds_are_distinct() {
        for ratios in ["[]", "[0.5]", "[1, false]", "[1, '0.25']", "[1, -1]", "[1, 0]", "[1, .nan]", "[1, -.inf]"] {
            let mut tree = pair();
            tree["ratios"] = serde_yaml::from_str(ratios).unwrap();
            assert_eq!(review(tree), InvalidLayout, "{ratios}");
        }
        let mut tree = pair();
        tree["orientation"] = "row".into();
        assert_eq!(review(tree), InvalidLayout);
        let mut tree = pair();
        tree["children"][0]["profile"]["type"] = "ssh".into();
        assert_eq!(review(tree), InvalidLayout);
        let mut tree = pair();
        tree["children"][0]["profile"]["options"] = true.into();
        assert_eq!(review(tree), InvalidLayout);
        assert_eq!(review(split(vec![local(); MAX_PANES], &[1.; MAX_PANES], "v")), ValidLocalLayout);
        assert_eq!(review(split(vec![local(); MAX_PANES + 1], &[1.; MAX_PANES + 1], "v")), ReviewLimit);
        let many = split(vec![local(); MAX_PANES], &[1.; MAX_PANES], "v");
        assert_eq!(review(split(vec![local(), many], &[1., 1.], "h")), ReviewLimit);
        let mut deep = pair();
        for _ in 1..MAX_DEPTH { deep = split(vec![deep], &[1.], "v"); }
        assert_eq!(review(deep.clone()), ValidLocalLayout);
        assert_eq!(review(split(vec![deep], &[1.], "v")), ReviewLimit);
    }

    #[test]
    fn review_accounts_for_extra_dividers_when_binarizing_siblings() {
        let mut tree = split(vec![local(); 4], &[1.; 4], "h");
        for _ in 0..MAX_DEPTH - 2 {
            tree = split(vec![tree, local()], &[1., 1.], "v");
        }
        assert_eq!(review(tree.clone()), ValidLocalLayout);
        assert_eq!(review(split(vec![tree, local()], &[1., 1.], "v")), UnrepresentableDepth);
        assert_eq!(minimum_binary_depth(&[1.; 4], &[0; 4]), Some(2));
    }

    #[test]
    fn sibling_groups_preserve_order_without_clamping() {
        let representable = |weights: &[f64]| {
            minimum_binary_depth(weights, &[0; MAX_PANES][..weights.len()]).is_some()
        };
        assert!(representable(&[1., 19.]));
        assert!(representable(&[19., 1.]));
        assert!(!representable(&[1., 20.]));
        assert!(!representable(&[20., 1.]));
        // Greedy right-fold at 1/21 would refuse; group the first two instead.
        assert!(representable(&[1., 1., 19.]));
        assert!(representable(&[1e308, 1e308]));
        assert!(representable(&[1e-309, 1e-309]));
        assert!(!representable(&[f64::MAX, f64::MIN_POSITIVE, f64::MIN_POSITIVE]));
        assert_eq!(review(split(vec![local(), local()], &[1., 999.], "v")), UnrepresentableGeometry);
    }
}
