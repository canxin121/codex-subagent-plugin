# codex-subagent-plugin

在 Codex 中并行运行子任务的插件。

## 前置条件
- 已安装 Codex CLI，且能在终端直接运行 `codex exec ...`。
- `~/.codex/config.toml`（或环境变量 `CODEX_HOME` 指向的目录）已存在，作为安全配置的来源。
- 构建阶段需要 Rust toolchain（`cargo`）。若已有预编译二进制，可跳过构建。

## 构建

```bash
cargo build --release
```

产物在 `target/release/codex-subagent-plugin`。

## 安装

需要构建后才能安装。

### 方案 A：使用脚本（推荐）

**Linux / macOS**

```bash
bash scripts/install.sh [--scope user|project] [--project <路径>] [--bin-dir <二进制目录>] [--no-build]
```

**Windows（PowerShell）**

```powershell
pwsh scripts/install.ps1 [-Scope user|project] [-Project <路径>] [-BinDir <二进制目录>] [-NoBuild]
```

选项说明：
- `--scope` / `-Scope`：安装到用户级 `~/.codex/skills`（默认）或项目级 `<project>/.codex/skills`。
- `--project` / `-Project`：当 scope=project 时指定项目根路径，默认当前目录。
- `--bin-dir` / `-BinDir`：指向已有的二进制目录，脚本会优先查找；省略则自动在 `target/release` 或 `bin/` 中查找，不存在则编译。
- `--no-build` / `-NoBuild`：找不到二进制时不自动编译。

脚本内部调用插件自带的 `install` 子命令，会重置已存在的安装目录，确保技能元数据与安全配置同步。

## 卸载

脚本：

```bash
bash scripts/uninstall.sh [--scope user|project] [--project <路径>]
```

```powershell
pwsh scripts/uninstall.ps1 [-Scope user|project] [-Project <路径>]
```

## 在 Codex 中使用

在聊天里直接描述需求即可，Codex 会选用这个插件，无需自己敲命令。示例：

- “并行 3 个子任务：写 README 示例、补测试、梳理未提交变更。”
- “继续运行上次补测试的任务。”

如果你需要手动运行二进制，下面是完整的命令参考。

## 适用场景

- 一次要跑两件以上彼此独立的事情，希望整体更快完成。
- 不同任务需要不同的读写权限或隔离目录。
- 想复用先前启动的任务并继续处理（用 `resume`）。

## 命令和参数

### run：启动一批并行子任务

```bash
codex-subagent-plugin run \
  -t "任务描述1" [-T read-only|workspace-write] -d /绝对/路径1 \
  -t "任务描述2" [-T read-only|workspace-write] -d /绝对/路径2 \
  [-p 并发数] [--heartbeat-secs 秒]
```

- `-t, --task`：任务文本，可重复。
- `-T, --task-sandbox-mode`：子任务沙箱，默认 `read-only`。
- `-d, --task-cd`：子任务工作目录，必须是绝对路径。
- `-p, --parallel`：最大并发数，默认等于任务数量。
- `--heartbeat-secs`：等待时每隔 N 秒向 **stderr** 打印心跳，默认 30，设 0 关闭。

### resume：继续上一批子任务

```bash
codex-subagent-plugin resume \
  -t "任务描述1" -s <SESSION_ID1> [-T read-only|workspace-write] \
  -t "任务描述2" -s <SESSION_ID2> [-T read-only|workspace-write] \
  [-p 并发数] [--heartbeat-secs 秒]
```

- `-s, --session`：要恢复的会话 ID，顺序需与 `-t` 对齐。

### 输出

两条命令都会返回 JSON 结果：

```jsonc
{
  "success": true,
  "results": [
    {
      "task": "写 README 示例",
      "success": true,
      "SESSION_ID": "abc123",   // 新任务时返回，下次 resume 要用
      "agent_messages": [...]     // 子任务的提示/摘要
    },
    {
      "task": "补测试",
      "success": false,
      "error": "..."            // 失败时的原因
    }
  ]
}
```

## 并行与沙箱规则

以下规则仅写在SKILL.md中要求ai去遵守，最后是否遵守取决于ai。

- 主会话是 read-only：子任务只能读不能写，目录不限。
- 主会话是 workspace-write：只读任务随意；需要写文件的子任务，工作目录必须位于当前工作目录或其子目录。
- 主会话是 danger-full-access：子任务读写目录均无限制。
- 原则：子任务权限 ≤ 主会话权限。要用的新目录先在主会话创建好，再把绝对路径传给 `-d`。

## 注意事项

- 插件为子任务使用独立的 Codex Home：`~/.codex/skills/codex-subagent-plugin/.codex`（或项目下 `.codex/skills/codex-subagent-plugin/.codex`）。会自动复制主会话的 `config.toml`（去掉 MCP 和 `approval_policy`,防止一些导致子任务会话无法正常结束的情况出现），可手动配置子任务需要的mcp或skill；若该文件已存在，则安装时会保留原有内容，不再覆盖。
