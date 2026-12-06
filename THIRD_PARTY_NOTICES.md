# Third-party notices / 第三方许可与来源

Full verbatim license texts are in [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES).

This file records known upstream materials checked into this repository. It is not a
complete dependency inventory and does not set a license for Purrminal’s own code.

本页索引仓库中已知的第三方材料，不是完整的依赖授权清单，也不为 Purrminal 自有代码授权。

## Tabby

- **Materials:** [default terminal palettes and community color schemes](crates/purrminal-themes/README.md),
  and [generated default shortcut data](crates/purrminal-keymap/src/defaults_data.rs).
- **Source:** [Eugeny/tabby](https://github.com/Eugeny/tabby). The community schemes
  were copied from revision `4f0654da4b95ed5b68a34abd09e15d268535c82d`.
- **Notice:** The pinned [upstream MIT License](https://github.com/Eugeny/tabby/blob/4f0654da4b95ed5b68a34abd09e15d268535c82d/LICENSE)
  credits the Tabby Developers. The complete notice is quoted in [THIRD_PARTY_LICENSES](THIRD_PARTY_LICENSES) and retained in the
  [theme crate’s attribution section](crates/purrminal-themes/README.md#attribution).
- Many community schemes trace back to [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes).
  Its [collection license](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/master/LICENSE)
  distinguishes the collection from individually authored themes; retain any
  theme-specific notices.

## GPUI 0.2.2

The optional Linux X11 focus and autorepeat preview uses two
[patch files](patches/) against the [GPUI 0.2.2 crate](https://crates.io/crates/gpui/0.2.2).
The crate declares Apache-2.0; its complete [Apache license text](patches/LICENSE-GPUI-APACHE-2.0.txt)
is preserved alongside the patches. The regular build does not apply these preview patches.

## xattr 0.2.3

[This vendored copy](patches/xattr-0.2.3/) carries a Linux compatibility
change. The original [MIT](patches/xattr-0.2.3/LICENSE-MIT) and
[Apache-2.0](patches/xattr-0.2.3/LICENSE-APACHE) texts remain in its directory.
