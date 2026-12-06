// English → 简体中文 for the remote views. Keep keys identical to the
// English literals in t("…") / tf("…") calls; `{}` placeholders must match.
const ZH_TABLE: &[(&str, &str)] = &[
    ("Imported {} host(s) from ~/.ssh/config", "已从 ~/.ssh/config 导入 {} 台主机"),
];

fn zh(en: &str) -> Option<&'static str> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| ZH_TABLE.iter().copied().collect()).get(en).copied()
}
