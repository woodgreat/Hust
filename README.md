# Hust

Hust 是面向 Rust、C、C# 与 Go 的源到源转译语言。当前仓库包含指导器和四个独立语言核。

**创造者：wood。** Hust 由 wood 创造；Zulu、龙小虾、龙二虾等 AI 是 wood 用来协助实现其想法和规则的编程工具/助手。提交记录或开发日志中的 AI 署名仅代表该段代码或文字的执笔实现，不代表语言创造归属。（Creator: **wood**. AIs such as Zulu assist wood in implementing his ideas and rules as code.)

## 核心版本

| 核心 | 产物 | 版本 |
|------|------|------|
| Conductor | `hustc` | 0.1.2+20261128130000 |
| Rust 语言核 | `hust_rust` | 0.3.17+20261204174830 |
| C 语言核 | `hust_c` | 0.1.5.20261230105341 |
| C# 语言核 | `hust_csharp` | 0.1.8.20261204174830 |
| Go 语言核 | `hust_go` | 0.1.6.20261204174830 |

版本变更与历史见 [`hust_version_history.md`](hust_version_history.md)（中英双语 /
bilingual）。

## 仓库布局

| 目录 | 产物 | 角色 |
|------|------|------|
| `Conductor/` | `hustc` | 指导器：读取配置、发现核、选核、编排构建与运行 |
| `Hust-Rust/` | `hust_rust` | Rust 语言核 |
| `Hust-C/` | `hust_c` | C 语言核 |
| `Hust-CSharp/` | `hust_csharp` | C# 语言核 |
| `Hust-Go/` | `hust_go` | Go 语言核 |
| `tests/` | - | 跨核集成与全量回归入口 |

一个项目只使用一个语言核，不支持混核。

## 快速开始

### 一体式构建安装（推荐）

```bash
./install.sh
hustc --cores
```

安装到 `~/.local/bin/`：
- `hustc` - Conductor CLI
- `hust_work/hust_core/hust_c/` - C 核心（含 include/ 和 lib/）
- `hust_work/hust_core/hust_rust/` - Rust 核心
- `hust_work/hust_core/hust_csharp/` - C# 核心（dll + 启动器）
- `hust_work/hust_core/hust_go/` - Go 核心

### 预编译二进制安装（第二种方式）

预编译包写到仓库外的 `../output/<平台>/<Hust版本号>/`（不进 git），安装后的
布局与源码安装一致：

- **Linux x64**：`../output/linux/<Hust版本号>/`，包含 `hustc` 与 Rust/C/C#/Go
  四个语言核；运行包内 `./install.sh`，默认装到 `$HOME/.local/bin`，支持
  `--prefix` 与 `--add-to-path`。
- **Windows x64**（次一级平台）：`../output/windows/<Hust版本号>/`，只包含
  `hustc.exe` 与 Rust 语言核；C/C#/Go 核不包含，`hustc --cores` 会把它们列为
  `unavailable`。运行包内 `install.ps1` / `install.cmd`。

打包、安装与总版本号规则见 `../Hust-Docs/binary_release/README.md`。

Prebuilt packages are written outside the repository to
`../output/<platform>/<Hust version>/` (not tracked by git), and install into the
same layout as the source installer:

- **Linux x64**: `../output/linux/<Hust version>/` contains `hustc` and all four
  language cores (Rust/C/C#/Go). Run `./install.sh` from the package; the default
  prefix is `$HOME/.local/bin`, with `--prefix` and `--add-to-path` options.
- **Windows x64** (secondary platform): `../output/windows/<Hust version>/`
  contains `hustc.exe` and the Rust core only; C/C#/Go cores are not included and
  `hustc --cores` reports them as `unavailable`. Run `install.ps1` / `install.cmd`
  from the package.

Packaging, installation and total-version rules:
`../Hust-Docs/binary_release/README.md`.

### 单独构建各部件

```bash
# Conductor
cd Conductor && cargo build --release

# Rust 核心
cd Hust-Rust && cargo build --release

# C 核心
cd Hust-C && make

# C# 核心
cd Hust-CSharp && dotnet build -c Release -o bin/core

# Go 核心
cd Hust-Go && go build -o hust_go ./src
```

详见各部件的 README.md：
- `Conductor/README.md`
- `Hust-Rust/howto_build.md`
- `Hust-C/README.md`
- `Hust-CSharp/README.md`
- `Hust-Go/README.md`

### 常用命令

```bash
hustc run main.hust                 # 单文件运行（auto：Rust -> C -> C# -> Go）
hustc run myproj --core-c           # 项目运行（显式 C 核）
hustc run myproj --core-csharp      # C# 核
hustc run myproj --core-go          # Go 核
hustc build myproj -o bin/app       # 构建产物
hustc check myproj --core-go        # 只转译，不调用目标编译器
hustc --cores                       # 列出可用核与工具链
```

模式默认值：`run` 使用 debug，`build` 使用 release；`--debug` / `--release` 覆盖。

旧脚本只需把 `hust` 改成 `hustc`。源码、`settings.config` 和项目目录结构不变。

## 测试

```bash
./tests/run_all.sh                  # Conductor + 四核 + P3
./tests/run_all.sh --with-install   # 加安装端到端
./tests/run_all.sh --strict         # 严格模式（Rust 已知问题已清零，等同全绿要求）
```

当前基线：Hust-Rust 122 正向 + 5 负向 + 8 运行时 + 63 单元；Hust-C 188/188 + 负向 11/11；
Hust-CSharp 119/119 + 负向 12/12；Hust-Go 156/156 + 负向 30/30；
Conductor 76/76，P3 四核 PASS。

单独运行：

```bash
cd Hust-Rust   && ./tests/run_tests.sh
cd Hust-C      && ./tests/run_tests.sh
cd Hust-CSharp && ./tests/run_tests.sh && ./tests/core_contract.sh
cd Hust-Go     && ./tests/run_tests.sh && ./tests/core_contract.sh
```

完整测试方法与基线见 `../Hust-Docs/doc/core_testing_guide.md`。

## 文档

- `../Hust-Docs/doc/develop_guide.md`：开发指引
- `../Hust-Docs/doc/core_development_playbook.md`：新语言核开发与 Conductor 接入
- `../Hust-Docs/doc/core_testing_guide.md`：语言核测试指引
- `../Hust-Docs/doc/core_csharp_write_guide_dg_cpt3.md`：C# 核专用说明
- `../Hust-Docs/doc/core_go_write_guide_dg_cpt4.md`：Go 核专用说明
- `../Hust-Docs/doc/conductor_multicore_design.md`：Conductor 多核设计

## 开源许可 / License

本项目采用 MIT 协议，可自由使用、修改、分发。

This project is licensed under the MIT License, can be freely used, modified, and distributed.

## 贡献 / Contributing

欢迎提交 Issue 或 Pull Request 改进此框架。

Welcome to submit Issues or Pull Requests to improve this framework.

<p align="center">
  <img src="etc/wood_logo.jpg" alt="Sword Docker Template" width="200"><br>
  <em>开源免费 • MIT 协议 / Open source • MIT License<br>Wood logo 是 Wood 项目的标识 / Wood logo is the trademark of Wood projects</em>
</p>
