# Hust Component and Version History / Hust 部件与版本历史

> Location / 文档位置：`Hust/hust_version_history.md`
> First compiled / 首次整理：2026-11-29
> Data source / 数据来源：this repository's git history / 本仓库 git 历史
> (`git log --all --follow -p -- <version file>`)
> Notes / 说明：only facts confirmable from git are recorded; missing version
> numbers or changes are not invented.
> 只记录能从 git 中确认的内容；git 中找不到的版本号或变更不补写。
> Repeated version numbers are merged by the third component; distinct
> timestamps and change notes are kept.
> 版本号重复时按第 3 位合并，保留不同时间戳与变更说明。

## 1. Current Components and Versions / 当前部件与版本

| Component / 部件 | Artifact / 产物 | Current version / 当前版本 | Version source / 版本来源 |
|------|------|----------|----------|
| Conductor | `hustc` | `0.1.2+20261128130000` | `Conductor/Cargo.toml` |
| Rust core / Rust 语言核 | `hust_rust` | `0.3.17+20261204174830` | `Hust-Rust/Cargo.toml` |
| C core / C 语言核 | `hust_c` | `0.1.5.20261230105341` | `Hust-C/main.c` (`HUST_C_VERSION`) |
| C# core / C# 语言核 | `hust_csharp` | `0.1.8.20261204174830` | `Hust-CSharp/Hust-CSharp.csproj`, `src/Program.cs` |
| Go core / Go 语言核 | `hust_go` | `0.1.6.20261204174830` | `Hust-Go/src/main.go` |

The Hust-Docs repository has no independent version number.
Hust-Docs 文档仓库没有独立版本号。

### Current Test Baselines / 当前测试基线

| Component / 部件 | Baseline / 基线 |
|------|------|
| Conductor | 76/76 |
| Hust-Rust | 122 positive + 5 negative + 8 runtime + 63 unit; `--strict` green<br>122 正向 + 5 负向 + 8 运行时 + 63 单元；`--strict` 全绿 |
| Hust-C | 188/188 total (177 positive + 11 negative)<br>188/188 总计（177 正向 + 11 负向） |
| Hust-CSharp | 119/119 total (107 positive + 12 negative)<br>119/119 总计（107 正向 + 12 负向） |
| Hust-Go | 156/156 positive + 30/30 negative<br>156/156 正向 + 30/30 负向 |

## 2. Version Rules / 版本号规则

Wood format `major.minor.patch.update` is defined in
`Hust-Docs/doc/wood_version_rule.md`.
Wood 格式 `major.minor.patch.update` 的定义见
`Hust-Docs/doc/wood_version_rule.md`。

Hust project conventions (effective 2026-11-29):
Hust 工程约定（2026-11-29 起）：

- Bump the third component only when a core's source code changes
  (`Hust-<Core>/src/**`, build entry, or behavior-affecting code).
- 语言核源码有修订（`Hust-<Core>/src/**`、构建入口或影响转译/构建行为的代码）
  → 升级该核第 3 位。
- Documentation, test notes, baselines, and logs alone do not bump versions.
- 仅文档、测试说明、基线或日志变更 → 不升版本。
- When several cores change in one round, decide each independently; cores
  without code changes keep their versions.
- 多个核同轮改动时各自独立判断，未改代码的核保持原版本。
- Cargo uses `+<timestamp>`. .NET `Version` accepts only 3–4 numeric parts, so
  the full version lives in `InformationalVersion` and `--version`.
- Cargo 使用 `+<时间戳>`；.NET 因 `Version` 只接受 3–4 段数字，完整版本放在
  `InformationalVersion` 与 `--version` 中。

## 3. Conductor (`hustc`) / 指导器

| Version / 版本 | Date / 日期 | Commit / 提交 | Main changes / 主要变更 |
|------|------|------|----------|
| `0.1.0` | 2026-11-24 | `8eb758a` | New CLI, core discovery and selection; later P3 real-core integration and dialect hints (`bd22e1b`).<br>新增 CLI、核发现与核选择；后续加入 P3 真核集成与方言提示（`bd22e1b`）。 |
| `0.1.0.20261127083800` | 2026-11-27 | `9b3d0af` | Added the fourth timestamp component to all cores.<br>统一补第 4 位构建时间戳。 |
| `0.1.1.20261127083800` | 2026-11-27 | `26f5204` | Third component normalized to start from 1.<br>第 3 位统一从 1 起。 |
| `0.1.2+20261128130000` | 2026-11-28 | `b2a5c61` | C#/Go integration completed; four-core support.<br>完成 C#/Go 接入，四核集成。 |

## 4. Hust-Rust (`hust_rust`) / Rust 语言核

The Rust core has the longest history. The table below merges multiple
timestamp commits that share the same third component. `0.2.0` and `0.3.0`
never existed in git: versions jump from `0.1.37` to `0.2.1`, and from
`0.2.9` to `0.3.1`.
Rust 核是历史最长的部件。下表按第 3 位合并同一版本的多次时间戳提交。
`0.2.0` 与 `0.3.0` 在 git 中不存在，版本分别从 `0.1.37` 跳到 `0.2.1`、
从 `0.2.9` 跳到 `0.3.1`。

| Version / 版本 | Date / 日期 | Commit / 提交 | Main changes / 主要变更 |
|------|------|----------|----------|
| `0.1.0` | 2026-04-12～2026-05-22 | `3792140` | Initial repository version; later adopted the Wood format.<br>仓库初始版本；随后采用 Wood 版本格式。 |
| `0.1.1` | 2026-05-23 | `451cac2` | Version numbering normalized.<br>版本号规范化。 |
| `0.1.2` | 2026-05-23 | `320b63a` | Function return values and the String type.<br>函数返回值与 String 类型。 |
| `0.1.3` | 2026-05-23 | `b46eee1` | Fixed-size arrays.<br>固定长度数组。 |
| `0.1.4` | 2026-05-23 | `11ec15f` | Fixed arrays, dynamic arrays (Vec), multidimensional arrays.<br>固定数组、动态数组（Vec）、多维数组。 |
| `0.1.5` | 2026-05-23 | `bfd2cf4` | Module system: `settings.config`, `pub`, `use`, multi-file builds.<br>模块系统：`settings.config`、`pub`、`use`、多文件。 |
| `0.1.6` | 2026-05-23～2026-05-26 | `b4a84c8` | Complete class system (class/interface/implements/extends); for-loop fixes.<br>完整类系统（class/interface/implements/extends）；for 循环修正。 |
| `0.1.7` | 2026-06-12 | `d6de3ba` | Array slicing.<br>数组切片。 |
| `0.1.8` | 2026-06-13 | `68492bd` | For-loop block updates; method-marker refactor.<br>for 循环代码块与方法标记重构。 |
| `0.1.9` | 2026-06-23 | `09138a3` | Nested for-loop brace-depth matching fix.<br>嵌套 for 花括号深度匹配修复。 |
| `0.1.10` | 2026-06-23～2026-09-08 | `06c5671` | Preserve declared types; array index conversion; multi-line formatting.<br>保留声明类型、数组索引转换、多行格式化。 |
| `0.1.11` | 2026-09-08 | `cfe09da` | Version update.<br>版本更新。 |
| `0.1.12` | 2026-09-09 | `83c1ee7` | Version update (two timestamps).<br>版本更新（两次时间戳）。 |
| `0.1.13` | 2026-09-11 | `5398eae` | Version update.<br>版本更新。 |
| `0.1.14` | 2026-09-11～2026-09-12 | `b11627c` | Version update; timestamp corrected to build time.<br>版本更新；时间戳修正为构建时刻。 |
| `0.1.15` | 2026-09-13 | `a58539d` | Version update.<br>版本更新。 |
| `0.1.16` | 2026-09-14 | `e62a215` | Version update.<br>版本更新。 |
| `0.1.17` | 2026-09-15 | `adedf4c` | r27 explicit conversion enhancements.<br>r27 类型转换增强。 |
| `0.1.18` | 2026-09-18 | `6d41c32` | r27 enhancements, unified `to_vec` interception, const array sizes.<br>r27 增强、`to_vec` 统一拦截、const 常量尺寸。 |
| `0.1.19` | 2026-09-19 | `57f1164` | Class and interface transpilation fixes.<br>类与接口转译双修复。 |
| `0.1.20` | 2026-09-19 | `f190b5b` | Version update (two timestamps).<br>版本更新（两次时间戳）。 |
| `0.1.21` | 2026-09-20 | `b99334b` | Rule 0 multidimensional arrays.<br>Rule 0 多维数组。 |
| `0.1.22` | 2026-09-20 | `e542d2b` | `{0}` zero initialization.<br>`{0}` 全零初始化。 |
| `0.1.23` | 2026-09-20～2026-09-21 | `c3e5b2e` | `hust run` modules, `--project` flag, class-wrapped interface layer.<br>`hust run` 模块、`--project` 开关、类包装接口层。 |
| `0.1.24` | 2026-09-22 | `0b4de61` | Inheritance depth optimization, automatic `recursion_limit`, inherited field names preserved.<br>继承层数优化、自动 `recursion_limit`、继承字段名保持。 |
| `0.1.25` | 2026-09-25 | `2ca4767` | Full Namespace implementation.<br>Namespace 完整实现。 |
| `0.1.26` | 2026-09-25 | `ced4c63` | Namespace system reservation.<br>Namespace 系统保留。 |
| `0.1.27` | 2026-09-26 | `031b924` | q9 string gray-zone detection fix.<br>q9 字符串灰区探测修复。 |
| `0.1.28` | 2026-09-27 | `d6b9a8e` | Version update.<br>版本更新。 |
| `0.1.29` | 2026-09-28 | `68c7d09` | Version update.<br>版本更新。 |
| `0.1.30` | 2026-09-28 | `43917aa` | Version update.<br>版本更新。 |
| `0.1.31` | 2026-09-29 | `4191929` | Version update.<br>版本更新。 |
| `0.1.32` | 2026-09-29 | `6f51adc` | Single-file mode module resolution fix.<br>单文件模式模块解析修复。 |
| `0.1.33` | 2026-10-03 | `e4d0654` | Constructor fixes and teaching-style errors.<br>构造器修复与教学式错误。 |
| `0.1.34` | 2026-10-06 | `6505419` | Teaching-style error for unrecognized `use` paths.<br>未识别 use 路径教学式错误。 |
| `0.1.35` | 2026-10-06 | `154fccb` | `use` syntax rules, system path simplification, mapping table expansion.<br>use 语法规则、系统库路径简化与映射表扩展。 |
| `0.1.36` | 2026-10-10 | `9c9225a` | B5 shape2 blank-matching fix.<br>B5 shape2 blank 匹配修复。 |
| `0.1.37` | 2026-10-10 | `b022b4a` | B11/B12/B13 fixes, shape interfaces, keyword table.<br>B11/B12/B13、shape interface、关键字表。 |
| `0.2.1` | 2026-10-11 | `2f84d7c` | Major bump: shape interfaces, keyword table, super/slice fixes.<br>主版本跃迁：shape interface、关键字表、super/slice 修复。 |
| `0.2.2` | 2026-10-17 | `3ff14e3` | B1 system namespace `use` fix; string literal protection.<br>B1 系统命名空间 use 修复、字符串字面量保护。 |
| `0.2.3` | 2026-10-17 | `194d2fa` | `.replaceit()` return code; debug output removed; repository tag `v0.2.3`.<br>`.replaceit()` 返回码、去除调试输出；仓库标签 `v0.2.3`。 |
| `0.2.4` | 2026-10-17 | `a803f3f` | `.replaceit()` switched to clone semantics.<br>`.replaceit()` 改为 clone 语义。 |
| `0.2.5` | 2026-10-17 | `df4b187` | Object dynamic arrays.<br>对象动态数组。 |
| `0.2.6` | 2026-10-18 | `d320990` | `readonly` method modifier.<br>readonly 方法修饰符。 |
| `0.2.7` | 2026-10-19 | `251dfc5` | `self`→`this` migration; B22 nested class fix.<br>self→this 迁移、B22 嵌套类修复。 |
| `0.2.8` | 2026-10-19 | `81bb1e8` | Version update.<br>版本更新。 |
| `0.2.9` | 2026-10-19 | `40bdca2` | Shape returns, type-word ban, cast-signature panic fix, identifiers kept verbatim.<br>shape 返回、类型词禁用、转换签名 panic 修复、标识符原样保留。 |
| `0.3.1` | 2026-10-20 | `4e69a3d` | B26/B27/B28: String auto-convert, parameter clone, readonly return clone.<br>B26/B27/B28：String 自动转换、参数 clone、readonly 返回 clone。 |
| `0.3.2` | 2026-10-20 | `b494914` | B29: formal parameters cloned on pass; scoped parameter table.<br>B29：形参传递 clone、作用域参数表。 |
| `0.3.3` | 2026-10-20 | `a961865` | `readonly` parameter decision documented.<br>readonly 参数决策文档。 |
| `0.3.4` | 2026-10-21 | `a75e557` | B34: identifier rewrites skip string literals; `str_scan` segment mapping.<br>B34：标识符改写跳过字符串；`str_scan` 分段映射。 |
| `0.3.5` | 2026-10-21 | `230a1e0` | B38: stop double `.to_string()`.<br>B38：停止重复 `.to_string()`。 |
| `0.3.6` | 2026-10-21 | `17205a1` | B39/B40/B41: array element clone, empty array literals, field-chain `len()`.<br>B39/B40/B41：数组元素 clone、空数组字面量、字段链 `len()`。 |
| `0.3.7` | 2026-10-22 | `178968c` | B42–B46: array types in return position.<br>B42–B46：返回位置的数组类型。 |
| `0.3.8` | 2026-10-22 | `efb4fc1` | B47: nested `continue`.<br>B47：嵌套 continue。 |
| `0.3.9` | 2026-10-22 | `a4bb700` | B47: parenthesized groups copied to their matching closing brace.<br>B47：括号组复制到配对右括号。 |
| `0.3.10` | 2026-10-31 | `a537e15` | System module naming rules revised.<br>系统模块命名规则修订。 |
| `0.3.11` | 2026-11-01 | `2a45be3` | System module naming rules revised.<br>系统模块命名规则修订。 |
| `0.3.12` | 2026-11-04～2026-11-27 | `4efbaed` | Version update; fourth timestamp component unified.<br>版本更新；统一补第 4 位时间戳。 |
| `0.3.13` | 2026-11-28 | `b2a5c61` | Four-core integration; `hust_rust` naming and installation.<br>四核集成；`hust_rust` 命名与安装。 |
| `0.3.14` | 2026-12-04 | `eefcaf8` | F1: fixed-array `Default` boundary 64→32 (33..64 no longer derives).<br>F1：固定数组 `Default` 边界 64→32（33..64 不再走 derive）。 |
| `0.3.15` | 2026-12-04 | `13ae5fd` | F2: `usize` accepted in a typed `for` header.<br>F2：typed `for` 头接受 `usize`。 |
| `0.3.16` | 2026-12-04 | `8749c84` | F3: nested-class array fields (Default detection/value, ctor element writes, nested method params).<br>F3：嵌套类数组字段（Default 检测与取值、构造器元素赋值、嵌套方法参数）。 |
| `0.3.17` | 2026-12-04 | `1ab1b82` | Round release stamp after F1–F3; no behavior change.<br>F1–F3 后的轮次收口版本号；无行为变更。 |

Additional notes / 补充说明：

- `eadf07c` (2026-10-03, an index/stash commit) temporarily showed `0.1.30`.
  It is not an official release and is excluded from the table.
- `eadf07c`（2026-10-03，index/stash 提交）曾把版本文件显示回 `0.1.30`；
  不是正式发布，未计入上表。
- Multiple fourth-component timestamps under one third component mean rebuild
  time or timestamp corrections, not a new third-component bump.
- 同一第 3 位存在多个第 4 位时间戳时，表示构建时间或时间戳修正，
  不重复升位。

## 5. Hust-C (`hust_c`) / C 语言核

| Version / 版本 | Date / 日期 | Commit / 提交 | Main changes / 主要变更 |
|------|------|------|----------|
| No version yet / 无版本号（早期） | 2026-11-21～2026-11-23 | `754cae8`, `aa82f66`, `28b8aec` | Layered architecture, control flow, classes/interfaces/vtable, modules and namespaces; tests moved from copied Rust cases to an independent C suite, 177/178 green.<br>分层架构、控制流、类/接口/vtable、模块与命名空间；测试从移植用例转为独立 C 测试组，177/178 全绿。 |
| `0.1.0` | 2026-11-24 | `5009d8e` | Introduced `HUST_C_VERSION`; completed the `transpile/build/info` core contract.<br>引入 `HUST_C_VERSION`，完成 `transpile/build/info` 核心契约。 |
| `0.1.0.20261127084000` | 2026-11-27 | `9b3d0af` | Added the fourth timestamp component.<br>统一补第 4 位时间戳。 |
| `0.1.1.20261127084000` | 2026-11-27 | `26f5204` | Third component normalized to start from 1; code stable thereafter at 179/179 + 11 negative.<br>第 3 位统一从 1 起；此后代码保持稳定，179/179 + 11 负向。 |
| `0.1.2.20261204131000` | 2026-12-04 | `48c6072` | F4: class-typed parameters registered for method calls; class-returning methods emitted; class-typed locals inside method bodies.<br>F4：类类型参数登记以正确改写方法调用；返回类的方法正常生成；方法体内类类型局部声明。 |
| `0.1.3.20261204155000` | 2026-12-04 | `b36763f` | R3: `.clone()`/`.moveit()` reduce to the value itself (a C struct is already a value).<br>R3：`.clone()`/`.moveit()` 归约为值本身（C 结构体本就是值）。 |
| `0.1.4.20261204174830` | 2026-12-04 | `1ab1b82` | Round release stamp after F4/R3; no behavior change.<br>F4/R3 后的轮次收口版本号；无行为变更。 |
| `0.1.5.20261230105341` | 2026-12-30 | `cb9634d` | Class dynamic-array fields (`HustVec_T`), class-body fixes (C-2/C-3/C-4), single-line members, and B5 deep copy (`Class_clone`) for classes with dynamic-array fields; suite 188/188 + 11 negative.<br>类字段动态数组（`HustVec_T`）、类体修复（C-2/C-3/C-4）、单行成员，以及含动态数组字段类的 B5 深复制（`Class_clone`）；测试 188/188 + 11 负向。 |

## 6. Hust-CSharp (`hust_csharp`) / C# 语言核

| Version / 版本 | Date / 日期 | Commit / 提交 | Main changes / 主要变更 |
|------|------|------|----------|
| `0.1.0` | 2026-11-26 | `147b19d` | Three-layer architecture (Preprocessor / Translator / CLI); classes, inheritance, interfaces, shape interfaces, semantic checks.<br>三层架构（Preprocessor / Translator / CLI）、类/继承/接口/形状接口、语义检查。 |
| `0.1.1.20261127083700` | 2026-11-27 | `0dfb479` | Version bump; prior work included `implements/extends` and type mapping. Note: this commit changed only the csproj; `CoreVersion` in `Program.cs` was synchronized in the next version.<br>版本升位；此前完成 `implements/extends`、类型映射等。注：此提交只改了 csproj，`Program.cs` 的 `CoreVersion` 直到下一版才同步。 |
| `0.1.2` / `0.1.2.20261128125000` | 2026-11-28 | `b2a5c61` | Four-core integration; .NET `Version` rules corrected; full version moved to `InformationalVersion` and `--version`; `Program.cs` synchronized.<br>四核集成；修正 .NET `Version` 规则，完整版本放入 `InformationalVersion` 与 `--version`，`Program.cs` 同步。 |
| `0.1.3.20261128125000` | 2026-11-28 | `fe31def` | Version bump; systematic suite expanded to 112 cases.<br>版本升位；系统性测试扩展到 112 例。 |
| `0.1.3` (no bump / 未升位) | 2026-11-29 | `b951449` | Case-sensitive module paths (unified version bump followed in the next commit).<br>模块路径大小写敏感（随后在下一条提交统一升位）。 |
| `0.1.4.20261129120000` | 2026-11-29 | `7379eaa` | P1: dynamic arrays upgraded to `List<T>`, `virtual/override`, CS0136 alpha-renaming, `super(...)`; tests 105 + 12.<br>P1：动态数组升级 `List<T>`、`virtual/override`、CS0136 alpha-renaming、`super(...)`；测试 105 + 12。 |
| `0.1.5.20261204132000` | 2026-12-04 | `3b19760` | F5: `i32[N]` mapped to `int[]` plus `new int[N]`; `public` fields routed through the declaration path; unsupported fixed-size multidimensional arrays report an error.<br>F5：`i32[N]` 映射为 `int[]` 并补 `new int[N]`；`public` 字段回到声明路径；不支持的多维定长数组改为报错。 |
| `0.1.6.20261204153000` | 2026-12-04 | `e6cd452` | R2: B5 default clone (per-class `Clone()`, copy at init/assign/parameter entry), `.clone()`/`.moveit()`, `usize` rejected with a clear error.<br>R2：B5 默认 clone（每类 `Clone()`，初始化/赋值/参数入口复制）、`.clone()`/`.moveit()`、`usize` 明确报错。 |
| `0.1.7.20261204163000` | 2026-12-04 | `bdb766a` | R4: copy helper renamed to internal `__HustClone`.<br>R4：复制辅助方法改为内部 `__HustClone`。 |
| `0.1.8.20261204174830` | 2026-12-04 | `1ab1b82` | Round release stamp after F5/R2/R4; no behavior change.<br>F5/R2/R4 后的轮次收口版本号；无行为变更。 |

## 7. Hust-Go (`hust_go`) / Go 语言核

| Version / 版本 | Date / 日期 | Commit / 提交 | Main changes / 主要变更 |
|------|------|------|----------|
| `0.1.0.20261127084900` | 2026-11-27 | `2b47b36` | Initial Go core; then layered architecture, semantic analysis, and `go build` integration; tests expanded to 144.<br>初始化 Go 核；随后建立分层架构、语义分析与 `go build` 集成，测试扩展到 144。 |
| `0.1.1.20261128125000` | 2026-11-28 | `b2a5c61` | Four-core integration; `Version` changed to a const; unified version output on stderr.<br>四核集成；`Version` 改为 const，统一 stderr 版本输出。 |
| `0.1.2.20261128125000` | 2026-11-28 | `fe31def` | Version bump; test matrix expanded to 150 cases.<br>版本升位；测试矩阵扩展到 150 例。 |
| `0.1.2` (no bump / 未升位) | 2026-11-29 | `b951449` | Case-sensitive module paths.<br>模块路径大小写敏感。 |
| `0.1.3.20261129120000` | 2026-11-29 | `7379eaa` | P1: `super(...)`, class-level `const`, `new T[n]`, interface blank-return inference; tests 125 + 30.<br>P1：`super(...)`、类内 `const`、`new T[n]`、接口 blank 返回推导；测试 125 + 30。 |
| `0.1.4.20261204143000` | 2026-12-04 | `8438979` | R1: B5 default clone (per-class `Clone()`, copy at init/assign/call/push), `.clone()`/`.moveit()`; five alias-dependent tests rewritten.<br>R1：B5 默认 clone（每类 `Clone()`，初始化/赋值/调用/push 复制）、`.clone()`/`.moveit()`；五个依赖别名的用例重写。 |
| `0.1.5.20261204163000` | 2026-12-04 | `bdb766a` | R4: copy helper renamed to `__hustClone`, out of the class API.<br>R4：复制辅助方法改名 `__hustClone`，移出类 API。 |
| `0.1.6.20261204174830` | 2026-12-04 | `1ab1b82` | Round release stamp after R1/R4; no behavior change.<br>R1/R4 后的轮次收口版本号；无行为变更。 |

## 8. Cross-Component Timeline / 跨部件时间线

| Date / 日期 | Event / 事件 |
|------|------|
| 2026-04-12 | Initial repository commit.<br>仓库初始提交。 |
| 2026-05-21 | Rust transpiler V0.1 completed.<br>Rust 转译器 V0.1 完成。 |
| 2026-05-23 | Rust: arrays, modules, and the class system landed.<br>Rust：数组、模块、类系统集中落地。 |
| 2026-09-08～09-15 | Rust timestamps switched to build time; r27 conversion enhancements.<br>Rust 版本时间戳改为构建时刻，r27 类型转换增强。 |
| 2026-10-17 | Rust `v0.2.3` release tag (the repository's only tag).<br>Rust `v0.2.3` 发布标签（仓库当前唯一标签）。 |
| 2026-10-20～10-22 | Rust B26–B47 fixes; versions 0.3.1 to 0.3.9.<br>Rust B26–B47 连续修复，版本从 0.3.1 到 0.3.9。 |
| 2026-11-04 | Rust `0.3.12`.<br>Rust `0.3.12`。 |
| 2026-11-21 | Hust-C core created.<br>Hust-C 核建立。 |
| 2026-11-23 | Hust-C modules/namespaces/project mode; 177/178 green.<br>Hust-C 模块/命名空间/项目模式，177/178 全绿。 |
| 2026-11-24 | Conductor `0.1.0`; four-core `transpile/build/info` contract.<br>Conductor `0.1.0`；四核 `transpile/build/info` 契约。 |
| 2026-11-26 | Hust-CSharp core created.<br>Hust-CSharp 核建立。 |
| 2026-11-27 | Hust-Go core created; all components received the fourth component and third-component normalization.<br>Hust-Go 核建立；全部件补第 4 位、第 3 位从 1 起。 |
| 2026-11-28 | Four-core integration completed; Rust `0.3.13`, C# `0.1.2`/`0.1.3`, Go `0.1.1`/`0.1.2`.<br>四核集成完成；Rust `0.3.13`、C# `0.1.2`/`0.1.3`、Go `0.1.1`/`0.1.2`。 |
| 2026-11-29 | Case-sensitive module paths; P1 boundaries closed; C# `0.1.4`, Go `0.1.3`.<br>模块路径大小写敏感；P1 边界收口；C# `0.1.4`、Go `0.1.3`。 |
| 2026-12-04 | Phoenix trap audit across all four cores; F1–F5 fixed; Rust `0.3.14`–`0.3.16`, C `0.1.2`, C# `0.1.5`.<br>四核复核 Phoenix 陷阱；修复 F1–F5；Rust `0.3.14`–`0.3.16`、C `0.1.2`、C# `0.1.5`。 |
| 2026-12-04 | Second round: B5 default clone on every core; `.clone()`/`.moveit()` on all cores. Round versions: Rust `0.3.17`, Go `0.1.6`, C# `0.1.8`, C `0.1.4`.<br>第二轮：四核落实 B5 默认 clone；四核支持 `.clone()`/`.moveit()`。收口版本：Rust `0.3.17`、Go `0.1.6`、C# `0.1.8`、C `0.1.4`。 |
| 2026-12-04 | Documentation round: dev guides, per-core test baselines, and the work log updated to the round versions; no code or version change.<br>文档收口：开发指引、各核测试基线与工作日志同步到本轮版本；不改代码、不升版本。 |
| 2026-12-30 | C core round: class dynamic-array fields, class-body fixes (C-2/C-3/C-4), single-line members, B5 deep copy on C; C `0.1.5`, suite 188/188 + 11 negative.<br>C 核一轮：类字段动态数组、类体修复（C-2/C-3/C-4）、单行成员、C 核 B5 深复制；C `0.1.5`，测试 188/188 + 11 负向。 |

## 9. Maintenance / 维护方法

Regenerate version changes for one component:
重新生成某个部件的版本变更：

```bash
cd Hust
git log --all --follow -p --format='@@%h %ad %s' --date=short -- \
  Hust-Rust/Cargo.toml |
  grep -E '^@@|^[+-]version = '
```

Version files for the other components:
其他部件的版本文件：

- Conductor: `Conductor/Cargo.toml`
- Hust-C: `Hust-C/main.c` (search `HUST_C_VERSION`)
- Hust-CSharp: `Hust-CSharp/Hust-CSharp.csproj`, `Hust-CSharp/src/Program.cs`
- Hust-Go: `Hust-Go/src/main.go` (search `const Version`)

Maintenance principles:
维护原则：

1. Append a row for each new version with date, commit, and changes.
   新增版本时追加对应部件的表格行，写明日期、提交与变更。
2. Merge multiple timestamps of the same third component into one row.
   同一第 3 位的多个时间戳合并到一行。
3. Do not invent facts that git cannot confirm; mark them in the notes if needed.
   git 中无法确认的内容不补写，必要时在“补充说明”中标注。
4. This document is a history record; it does not replace each core's current
   baseline in `tests/tests.md`.
   本文档只做历史记录，不替代各核 `tests/tests.md` 的当前基线。
