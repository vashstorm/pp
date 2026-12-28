<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><strong>纸飞机 · 终端里的编程助手</strong></p>
<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong> · <a href="docs/guide.zh-CN.md">完整使用指南</a></p>

在项目目录里运行 `pp`，让它帮你读代码、修改文件、运行测试。直接带上问题就能开始对话，加上 `-p` 则在回答后退出。

```sh
pp "从程序入口开始，解释一条请求是怎么处理的。"
git diff --staged | pp -p "审查暂存的改动，指出可能引入的缺陷和对应行号。"
```

## 安装

`pp` 支持 macOS 和 Linux，运行时需要 `bash`。可以直接[安装发行包](docs/guide.zh-CN.md#发行包安装)。如果从源码安装，请准备好稳定版 Rust（支持 Edition 2024）、C 工具链、GNU Make 和 `uv`，然后在本仓库根目录运行以下命令。

```sh
make install
export PATH="$HOME/.local/bin:$PATH"
pp --version
```

## 首次使用

1. 进入要处理的项目目录，在终端运行 `pp`。如果出现外观向导，可按 `Esc` 跳过。
2. 在 `pp` 输入框中输入 `/login`，选择服务商并按提示登录。使用 API 密钥时，跳过登录，按[模型配置示例](docs/guide.zh-CN.md#模型目录modelsyml)编辑 `~/.pp/agent/models.yml`。
3. 输入 `/model` 选择模型。输入问题后按 `Enter` 发送。

## 在对话中改代码

输入 `@` 可以选择文件或目录。以本仓库为例，先让 `pp` 解释一段代码。

```text
从 @src/main.rs 开始，追踪 pp -p 是怎么合并提示词和管道输入的。先别改代码。
```

等它回答后，在同一会话里继续。

```text
检查是否有测试验证两段输入都被保留。如果没有，补一个。运行相关测试并汇报结果。
```

默认的 `manual` 模式允许读取工作区文件。写入文件或执行需要授权的命令时，`pp` 会请你确认。改动较大时，可以用 `/plan` 开头，例如 `/plan 拆分配置加载模块，保持现有配置兼容`，审阅计划后再决定是否执行。

| 想做什么 | 在 `pp` 中操作 |
| --- | --- |
| 补充当前任务的要求 | 输入补充内容，按 `Enter` |
| 等当前任务结束后再处理下一条 | 输入新任务，按 `Alt + Enter`（macOS 用 `⌥ + Enter`） |
| 取消正在运行的任务 | 按 `Esc` |
| 开启新会话或找回历史会话 | `/new` 或 `/resume` |
| 查看帮助或退出 | `/help` 或 `/exit` |

会话默认自动保存。退出后，在终端运行 `pp -c` 继续最近修改的会话，或用 `pp -r` 搜索并选择历史会话。

## 在脚本中使用

`pp -p` 会把管道输入和提示词一起交给模型，输出结果后退出。默认只开放 `Read`、`Grep` 和 `Glob`，适合分析代码和审查改动。

```sh
# 将未暂存改动的审查结果保存到文件
git diff | pp -p -o review.md "列出可能改变现有行为的改动，并建议如何验证。"

# 输出一条 JSON 结果，限时两分钟，不保存会话
pp -p --mode json --timeout 2m --ephemeral "找出项目的测试入口和运行命令。"
```

运行 `pp --help` 查看启动参数，或用 `pp doctor` 离线检查配置和运行环境。

[常用命令与快捷键](docs/guide.zh-CN.md#常用命令与快捷键) · [权限与沙盒](docs/guide.zh-CN.md#工具执行权限与沙盒) · [扩展能力](docs/guide.zh-CN.md#扩展能力) · [开发与验证](docs/guide.zh-CN.md#开发与验证)

---

灵感来自 [Pi](https://github.com/badlogic/pi-mono)，模型接口由 [async-openai](https://github.com/64bit/async-openai) 提供支持。
