//! Offline review and explicit, row-based projection of Tabby v1.0.238 split
//! layouts. Neither API resolves profile IDs or constructs a launch command.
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
const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MAX_CWD_BYTES: usize = 4096;

/// Only the ordered geometry and explicit directories, never the embedded
/// profiles, commands, environment, titles, shortcuts or session state.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalSplitNode {
    Leaf { cwd: String },
    Split {
        /// Tabby's `v` divides height (top/bottom); `h` divides width.
        vertical: bool,
        /// The fraction occupied by the first child, at native f32 precision.
        ratio: f32,
        first: Box<Self>,
        second: Box<Self>,
    },
}

/// Fixed messages are safe for CLI diagnostics: serde errors and source
/// values (including private YAML fields and directories) never escape.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocalSplitImportError {
    #[error(transparent)]
    TabbySource(#[from] super::TabbySourceError),
    #[error("invalid Tabby YAML")]
    InvalidYaml,
    #[error("expected a Tabby configuration with a profiles list")]
    InvalidSource,
    #[error("no profile at that one-based source row")]
    RowNotFound,
    #[error("selected profile is not a named split layout")]
    NotSplitLayout,
    #[error("selected layout has no saved layout token")]
    MissingToken,
    #[error("invalid or unsupported saved layout structure")]
    InvalidLayout,
    #[error("layout contains a non-local or unrecognized pane")]
    UnsupportedPane,
    #[error("unsupported number of children in split")]
    UnsupportedArity,
    #[error("original split proportions cannot be represented")]
    UnrepresentableGeometry,
    #[error("layout needs more than eight split levels in Purrminal")]
    UnrepresentableDepth,
    #[error("source or layout exceeds the import limit")]
    ReviewLimit,
    #[error("layout contains saved session state")]
    LiveState,
    #[error("every pane must have an explicit, literal absolute Linux working directory")]
    InvalidCwd,
}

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

fn positive_weight(v: &Value) -> Option<f64> {
    let Value::Number(n) = v else { return None };
    n.as_f64().filter(|x| x.is_finite() && *x > 0.0)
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
                *weight = positive_weight(ratio).ok_or(InvalidLayout)?;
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

// Find the shallowest binary tree of adjacent siblings. Both the read-only
// review and the explicit import use exactly the same cuts, axis and f32
// divider constraints. Among equally shallow trees use the leftmost valid cut.
#[derive(Clone, Copy)]
struct Cut { pivot: usize, ratio: f32 }

struct BinaryPlan {
    height: usize,
    cuts: [[Option<Cut>; MAX_PANES + 1]; MAX_PANES],
}

impl BinaryPlan {
    fn build(weights: &[f64], heights: &[usize]) -> Option<Self> {
        let n = weights.len();
        if !(1..=MAX_PANES).contains(&n) || n != heights.len() { return None; }
        let scale = weights.iter().copied().fold(0.0, f64::max);
        let mut sums = [[0.0; MAX_PANES + 1]; MAX_PANES];
        let mut depths = [[None; MAX_PANES + 1]; MAX_PANES];
        let mut cuts = [[None; MAX_PANES + 1]; MAX_PANES];
        for i in (0..n).rev() {
            depths[i][i + 1] = Some(heights[i]);
            for j in (i + 1)..=n {
                // Scaling prevents overflow; computing each interval separately
                // avoids erasing a narrow trailing interval by subtraction.
                sums[i][j] = sums[i][j - 1] + weights[j - 1] / scale;
                for k in (i + 1)..j {
                    if let (Some(left), Some(right)) = (depths[i][k], depths[k][j]) {
                        let ratio = (sums[i][k] / sums[i][j]) as f32;
                        let depth = 1 + left.max(right);
                        if (0.05..=0.95).contains(&ratio)
                            && depths[i][j].is_none_or(|old| depth < old) {
                            depths[i][j] = Some(depth);
                            cuts[i][j] = Some(Cut { pivot: k, ratio });
                        }
                    }
                }
            }
        }
        Some(Self { height: depths[0][n]?, cuts })
    }

    // Consume fully validated child subtrees in source order, once each;
    // no embedded profile or launch options are part of a projected leaf.
    fn emit(
        &self, i: usize, j: usize, vertical: bool,
        children: &mut impl Iterator<Item = LocalSplitNode>,
    ) -> Option<LocalSplitNode> {
        if j == i + 1 { return children.next(); }
        let Cut { pivot, ratio } = self.cuts[i][j]?;
        Some(LocalSplitNode::Split {
            vertical, ratio,
            first: Box::new(self.emit(i, pivot, vertical, children)?),
            second: Box::new(self.emit(pivot, j, vertical, children)?),
        })
    }
}

fn minimum_binary_depth(weights: &[f64], heights: &[usize]) -> Option<usize> {
    BinaryPlan::build(weights, heights).map(|plan| plan.height)
}

// Only literal named fields have defined meaning here. In particular, serde_yaml
// does not expand YAML merge keys on Value by default: do not accidentally
// accept a token whose omitted state or launch type came from a merge.
fn literal_keys(v: &Value) -> bool {
    matches!(v, Value::Mapping(m) if m.keys().all(|k| matches!(k, Value::String(s) if s != "<<")))
}

fn literal_cwd(cwd: &str) -> bool {
    let bytes = cwd.as_bytes();
    cwd.len() <= MAX_CWD_BYTES && cwd.starts_with('/') && !cwd.starts_with("//")
        && !cwd.contains('\\') && !cwd.contains("://")
        && !(bytes.get(1).is_some_and(u8::is_ascii_alphabetic) && bytes.get(2) == Some(&b':'))
        && !cwd.split('/').any(|c| c == "..")
        && !cwd.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}' | '\u{fffd}'))
}

/// Select exactly the one-based index in the original top-level `profiles`
/// sequence, including non-layout rows. This is a separate, explicit path:
/// ordinary configuration conversion remains a read-only review of layouts.
/// Never consult defaults, resolve a reference, probe a path or open a pane.
pub fn local_split_source(text: &str, source_row: usize) -> Result<LocalSplitNode, LocalSplitImportError> {
    use LocalSplitImportError as E;
    if text.len() > MAX_SOURCE_BYTES { return Err(E::ReviewLimit); }
    let index = source_row.checked_sub(1).ok_or(E::RowNotFound)?;
    let root: Value = serde_yaml::from_str(text).map_err(|_| E::InvalidYaml)?;
    if !literal_keys(&root) { return Err(E::InvalidSource); }
    super::require_clear_source(&root)?;
    let Some(Value::Sequence(profiles)) = field(&root, "profiles") else { return Err(E::InvalidSource) };
    let row = profiles.get(index).ok_or(E::RowNotFound)?;
    if kind(row) != Some("split-layout") { return Err(E::NotSplitLayout); }
    if !literal_keys(row) { return Err(E::InvalidLayout); }
    let options = field(row, "options").unwrap_or(&Value::Null);
    if matches!(options, Value::Mapping(_)) && !literal_keys(options) { return Err(E::InvalidLayout); }
    // Reuse the offline review: the tree must already be bounded, structurally
    // valid, stateless, all-local, and have at least two panes. That review is
    // deliberately broader than projection (a profile need not have a captured
    // directory for review). Never turn a rejection into a leaf.
    match assess(options) {
        SplitLayoutReason::MissingToken => return Err(E::MissingToken),
        SplitLayoutReason::InvalidLayout => return Err(E::InvalidLayout),
        SplitLayoutReason::UnsupportedPane => return Err(E::UnsupportedPane),
        SplitLayoutReason::UnrepresentableGeometry => return Err(E::UnrepresentableGeometry),
        SplitLayoutReason::UnrepresentableDepth => return Err(E::UnrepresentableDepth),
        SplitLayoutReason::ReviewLimit => return Err(E::ReviewLimit),
        SplitLayoutReason::LiveState => return Err(E::LiveState),
        SplitLayoutReason::ValidLocalLayout => {}
    }
    project(field(options, "recoveryToken").ok_or(E::MissingToken)?).map(|(tree, _height)| tree)
}

// Called only after the same, immutable tree has passed assess().
fn project(node: &Value) -> Result<(LocalSplitNode, usize), LocalSplitImportError> {
    use LocalSplitImportError as E;
    if !literal_keys(node) { return Err(E::InvalidLayout); }
    match kind(node) {
        Some("app:local-tab") => {
            let profile = field(node, "profile").filter(|p| literal_keys(p)).ok_or(E::InvalidLayout)?;
            let options = field(profile, "options").ok_or(E::InvalidCwd)?;
            if matches!(options, Value::Mapping(_)) && !literal_keys(options) { return Err(E::InvalidLayout); }
            match field(options, "cwd") {
                Some(Value::String(cwd)) if literal_cwd(cwd) => Ok((LocalSplitNode::Leaf { cwd: cwd.clone() }, 0)),
                _ => Err(E::InvalidCwd),
            }
        }
        Some("app:split-tab") => {
            let Some(Value::Sequence(children)) = field(node, "children") else { return Err(E::InvalidLayout) };
            let Some(Value::Sequence(ratios)) = field(node, "ratios") else { return Err(E::InvalidLayout) };
            if children.len() != ratios.len() { return Err(E::InvalidLayout); }
            match children.as_slice() {
                [only] => return project(only), // No divider to retain.
                [] => return Err(E::UnsupportedArity),
                _ => {}
            }
            let vertical = match field(node, "orientation") {
                Some(Value::String(axis)) if axis == "h" => false,
                Some(Value::String(axis)) if axis == "v" => true,
                _ => return Err(E::InvalidLayout),
            };
            let weights: Vec<_> = ratios.iter().map(positive_weight)
                .collect::<Option<_>>().ok_or(E::InvalidLayout)?;
            let (trees, heights): (Vec<_>, Vec<_>) = children.iter().map(project)
                .collect::<Result<Vec<_>, _>>()?.into_iter().unzip();
            let plan = BinaryPlan::build(&weights, &heights).ok_or(E::UnrepresentableGeometry)?;
            let tree = plan.emit(0, trees.len(), vertical, &mut trees.into_iter()).ok_or(E::InvalidLayout)?;
            Ok((tree, plan.height))
        }
        _ => Err(E::UnsupportedPane),
    }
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
        let too_deep = split(vec![tree, local()], &[1., 1.], "v");
        assert_eq!(review(too_deep.clone()), UnrepresentableDepth);
        assert_eq!(project_tree(too_deep), Err(super::LocalSplitImportError::UnrepresentableDepth));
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

    fn local_at(cwd: &str) -> Value {
        let mut leaf = local();
        leaf["profile"]["options"] = map(&[("cwd", cwd.into())]);
        leaf
    }
    fn named(tree: Value) -> Value {
        map(&[("name", "Repeated display name".into()), ("type", "split-layout".into()),
            ("options", map(&[("recoveryToken", tree)]))])
    }
    fn yaml(rows: Vec<Value>) -> String {
        serde_yaml::to_string(&map(&[("profiles", Value::Sequence(rows))])).unwrap()
    }
    fn project_tree(tree: Value) -> Result<super::LocalSplitNode, super::LocalSplitImportError> {
        super::local_split_source(&yaml(vec![named(tree)]), 1)
    }
    fn two_at(cwd: &str) -> Value {
        split(vec![local_at(cwd), local_at("/fixture/other")], &[1., 1.], "h")
    }

    #[test]
    fn explicit_source_row_projects_only_geometry_and_literal_cwds() {
        use super::{local_split_source, LocalSplitImportError as E, LocalSplitNode::{Leaf, Split}};
        let cwd = "/合成路径/@ spaces ";
        let mut a = local_at(cwd);
        a["tabCustomTitle"] = "NOT_RETAINED_TITLE".into();
        a["savedState"] = false.into();
        a["profile"]["id"] = "NOT_RETAINED_ID".into();
        a["profile"]["options"]["command"] = "NOT_RETAINED_COMMAND".into();
        a["profile"]["options"]["args"] = serde_yaml::from_str("[NOT_RETAINED_ARG]").unwrap();
        a["profile"]["options"]["env"] = map(&[("MARK", "NOT_RETAINED_ENV".into())]);
        a["profile"]["options"]["restoreFromPTYID"] = Value::Null;
        let tree = split(vec![a, split(vec![local_at("/"), local_at("/different")], &[3., 1.], "v")], &[1., 3.], "h");
        let source = yaml(vec![
            map(&[("type", "local".into())]),
            named(two_at("/different-row")),
            named(split(vec![tree], &[7.], "v")),
            named(Value::Null),
        ]);
        assert_eq!(local_split_source(&source, 3), Ok(Split {
            vertical: false, ratio: 0.25,
            first: Box::new(Leaf { cwd: cwd.into() }),
            second: Box::new(Split { vertical: true, ratio: 0.75,
                first: Box::new(Leaf { cwd: "/".into() }),
                second: Box::new(Leaf { cwd: "/different".into() }),
            }),
        }));
        assert_ne!(local_split_source(&source, 2), local_split_source(&source, 3));
        assert_eq!(local_split_source(&source, 1), Err(E::NotSplitLayout));
        assert_eq!(local_split_source(&source, 4), Err(E::MissingToken));
        for row in [0, 5, usize::MAX] {
            assert_eq!(local_split_source(&source, row), Err(E::RowNotFound));
        }
        assert_eq!(local_split_source("profiles: [\n  PRIVATE_YAML:", 1), Err(E::InvalidYaml));
        for invalid in ["null", "[]", "profiles: null", "profiles: {}"] {
            assert_eq!(local_split_source(invalid, 1), Err(E::InvalidSource));
        }
        assert_eq!(local_split_source(&" ".repeat(super::MAX_SOURCE_BYTES + 1), 1), Err(E::ReviewLimit));
    }

    #[test]
    fn projection_never_derives_missing_cwd_from_profiles_or_defaults() {
        use super::LocalSplitImportError as E;
        let source = r#"terminal: {profile: existing}
profileDefaults: {local: {options: {cwd: /not-selected}}}
profiles:
  - {type: local, id: existing, options: {cwd: /not-selected}}
  - type: split-layout
    options:
      recoveryToken:
        type: app:split-tab
        orientation: h
        ratios: [1, 1]
        children:
          - {type: app:local-tab, profile: {type: local, options: {cwd: /kept}}}
          - {type: app:local-tab, profile: {type: local, id: existing}}
"#;
        assert_eq!(super::local_split_source(source, 2), Err(E::InvalidCwd));
        let bad = ["", "~", "relative", "$HOME", "file:///path", "//server/share", r"\\server\share",
            "C:/elsewhere", "/C:/elsewhere", r"/x\y", "/first/../other", "/line\nfeed",
            "/nul\0x", "/x\u{7f}", "/x\u{85}", "/x\u{2028}", "/x\u{202e}", "/x\u{fffd}"];
        for cwd in bad {
            assert_eq!(project_tree(two_at(cwd)), Err(E::InvalidCwd), "{cwd:?}");
        }
        let longest = format!("/{}", "a".repeat(super::MAX_CWD_BYTES - 1));
        assert!(project_tree(two_at(&longest)).is_ok());
        assert_eq!(project_tree(two_at(&(longest + "x"))), Err(E::InvalidCwd));
        for non_string in [Value::Null, false.into(), 23.into(), Value::Sequence(vec![]), map(&[])] {
            let mut t = two_at("/a");
            t["children"][1]["profile"]["options"]["cwd"] = non_string;
            assert_eq!(project_tree(t), Err(E::InvalidCwd));
        }
        for merged in [
            "{type: local, options: {cwd: /x}, <<: {options: {restoreFromPTYID: kept}}}",
            "{type: local, options: {cwd: /x, <<: {restoreFromPTYID: kept}}}",
        ] {
            let mut t = two_at("/a");
            t["children"][1]["profile"] = serde_yaml::from_str(merged).unwrap();
            assert_eq!(project_tree(t), Err(E::InvalidLayout));
        }
    }

    #[test]
    fn projection_refuses_whole_tree_even_when_a_sibling_is_valid() {
        use super::LocalSplitImportError as E;
        for kind in ["app:ssh-tab", "app:serial-tab", "app:telnet-tab", "plugin:other"] {
            let mut t = two_at("/a");
            t["children"][1]["type"] = kind.into();
            assert_eq!(project_tree(t), Err(E::UnsupportedPane));
        }
        let mut t = two_at("/a");
        t["children"][1] = Value::Null;
        assert_eq!(project_tree(t), Err(E::UnsupportedPane));
        for state in [0.into(), "".into(), map(&[]), Value::Sequence(vec![]), true.into()] {
            let mut t = two_at("/a");
            t["children"][1]["savedState"] = state.clone();
            assert_eq!(project_tree(t), Err(E::LiveState));
            let mut t = two_at("/a");
            t["children"][1]["profile"]["options"]["restoreFromPTYID"] = state.clone();
            assert_eq!(project_tree(t), Err(E::LiveState));
            let mut t = two_at("/a");
            t["savedState"] = state;
            assert_eq!(project_tree(t), Err(E::LiveState));
        }
        let mut t = two_at("/a");
        t["orientation"] = "horizontal".into();
        assert_eq!(project_tree(t), Err(E::InvalidLayout));
        assert_eq!(project_tree(split(vec![local_at("/a")], &[1.], "h")), Err(E::InvalidLayout));
        // Check all siblings, including ones after a valid binary prefix.
        let mut t = split(vec![local_at("/a"); 3], &[1., 1., 1.], "h");
        t["children"][2]["profile"]["options"]["cwd"] = "relative".into();
        assert_eq!(review(t.clone()), ValidLocalLayout); // Shape review need not inspect directories.
        assert_eq!(project_tree(t), Err(E::InvalidCwd));
    }

    // Independent geometry oracle: traverse the actual emitted dividers, not
    // the planner's weights. Each leaf must occupy its original interval.
    fn intervals(tree: &super::LocalSplitNode, vertical: bool, start: f64, span: f64,
                 out: &mut Vec<(String, f64, f64)>) {
        use super::LocalSplitNode::{Leaf, Split};
        match tree {
            Leaf { cwd } => out.push((cwd.clone(), start, span)),
            Split { vertical: axis, ratio, first, second } => {
                assert_eq!(*axis, vertical);
                assert!((0.05..=0.95).contains(ratio));
                let first_span = span * f64::from(*ratio);
                intervals(first, vertical, start, first_span, out);
                intervals(second, vertical, start + first_span, span - first_span, out);
            }
        }
    }

    #[test]
    fn flat_multiway_layouts_preserve_every_interval_axis_and_cwd() {
        for n in 3..=MAX_PANES {
            let mut sets = vec![
                vec![1.; n],
                (0..n).map(|i| (1 + (i * 7) % 11) as f64).collect(),
                vec![1e308; n],
                vec![1e-309; n],
            ];
            if n == 3 {
                sets.extend([vec![1., 1., 19.], vec![19., 1., 1.]]);
            }
            for weights in sets {
                let vertical = n % 2 == 1;
                let source = split((0..n).map(|i| local_at(&format!("/pane-{i}"))).collect(),
                    &weights, if vertical { "v" } else { "h" });
                let tree = project_tree(source.clone()).unwrap();
                assert_eq!(project_tree(source.clone()).unwrap(), tree); // stable plan for --save
                assert_eq!(review(source), ValidLocalLayout);
                let mut actual = Vec::new();
                intervals(&tree, vertical, 0., 1., &mut actual);
                assert_eq!(actual.len(), n);
                let scale = weights.iter().copied().fold(0.0, f64::max);
                let total: f64 = weights.iter().map(|w| w / scale).sum();
                let mut edge = 0.0;
                for (i, (cwd, start, width)) in actual.into_iter().enumerate() {
                    let original = (weights[i] / scale) / total;
                    assert_eq!(cwd, format!("/pane-{i}"));
                    assert!((start - edge).abs() < 2e-7);
                    assert!((original - width).abs() < 2e-7);
                    edge += original;
                }
            }
        }
    }

    #[test]
    fn nary_planner_preserves_nested_axes_and_counts_existing_child_depth() {
        use super::LocalSplitNode::{Leaf, Split};
        // A left-to-right cut at 1/3 adds two levels to the last child, which
        // is already seven levels deep. The 2/3 cut is the only usable tree.
        let mut deep = local_at("/base");
        for i in 0..7 {
            deep = split(vec![local_at(&format!("/nested-{i}")), deep], &[1., 1.], "v");
        }
        let nested = project_tree(deep.clone()).unwrap();
        let source = split(vec![local_at("/first"), local_at("/second"), deep], &[1.; 3], "h");
        assert_eq!(project_tree(source).unwrap(), Split {
            vertical: false, ratio: 2.0 / 3.0,
            first: Box::new(Split { vertical: false, ratio: 0.5,
                first: Box::new(Leaf { cwd: "/first".into() }),
                second: Box::new(Leaf { cwd: "/second".into() }),
            }),
            second: Box::new(nested),
        });
    }

    #[test]
    fn nary_projection_never_drops_an_unrepresentable_or_unsupported_sibling() {
        use super::LocalSplitImportError as E;
        for (axis, weights) in [("h", [1., 1., 100.]), ("v", [100., 1., 1.])] {
            assert_eq!(project_tree(split(vec![local_at("/here"); 3], &weights, axis)),
                Err(E::UnrepresentableGeometry));
        }
        let mut source = split(vec![local_at("/ok"); MAX_PANES], &[1.; MAX_PANES], "v");
        source["children"][MAX_PANES - 1]["savedState"] = true.into();
        assert_eq!(project_tree(source.clone()), Err(E::LiveState));
        source["children"][MAX_PANES - 1]["savedState"] = false.into();
        source["children"][MAX_PANES - 1]["type"] = "app:ssh-tab".into();
        assert_eq!(project_tree(source), Err(E::UnsupportedPane));
    }

    #[test]
    fn projection_preserves_bounds_and_f32_dividers_without_clamping() {
        use super::{LocalSplitImportError as E, LocalSplitNode};
        for (weights, expected) in [([1., 19.], 0.05), ([19., 1.], 0.95),
            ([1e308, 1e308], 0.5), ([1e-309, 1e-309], 0.5)] {
            let out = project_tree(split(vec![local_at("/a"); 2], &weights, "v")).unwrap();
            assert!(matches!(out, LocalSplitNode::Split { vertical: true, ratio, .. } if ratio == expected));
        }
        for weights in [[1., 20.], [20., 1.], [f64::MAX, f64::MIN_POSITIVE]] {
            assert_eq!(project_tree(split(vec![local_at("/a"); 2], &weights, "v")), Err(E::UnrepresentableGeometry));
        }
        for ratios in ["[]", "[1]", "[0,1]", "[1,-1]", "[1,'2']", "[1,false]", "[1,.inf]", "[.nan,2]"] {
            let mut t = two_at("/a");
            t["ratios"] = serde_yaml::from_str(ratios).unwrap();
            assert_eq!(project_tree(t), Err(E::InvalidLayout));
        }
        let mut full = local_at("/a");
        for _ in 0..4 { full = split(vec![full.clone(), full], &[1., 1.], "h"); }
        assert!(project_tree(full.clone()).is_ok()); // exactly 16 leaves
        assert_eq!(project_tree(split(vec![full, local_at("/b")], &[1., 1.], "h")), Err(E::ReviewLimit));
        let mut deep = two_at("/a");
        for _ in 1..MAX_DEPTH { deep = split(vec![deep], &[1.], "v"); }
        assert!(project_tree(deep.clone()).is_ok());
        assert_eq!(project_tree(split(vec![deep], &[1.], "v")), Err(E::ReviewLimit));
    }
}
