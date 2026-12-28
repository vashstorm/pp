<h1 align="center"><img src="docs/assets/logo.svg" alt="pp" width="40" height="40" align="middle" /> pp</h1>

<p align="center"><strong>Paper Plane · A coding agent for your terminal</strong></p>
<p align="center"><strong>English</strong> · <a href="README.zh-CN.md">简体中文</a> · <a href="docs/guide.md">User guide</a></p>

Run `pp` in your project directory to explore code, edit files, and run tests. Use `pp` for a conversation or add `-p` for a single answer.

```sh
pp "Trace a request through this project, starting at the entry point."
git diff --staged | pp -p "Review the staged changes for bugs and include line numbers."
```

## Install

`pp` runs on macOS and Linux and requires `bash`. [Install a release package](docs/guide.md#release-packages) or build from source with stable Rust (Edition 2024), a C toolchain, GNU Make, and `uv`. Run the following commands from the root of this repository to build and install `pp`.

```sh
make install
export PATH="$HOME/.local/bin:$PATH"
pp --version
```

## First session

1. Open a terminal in the project you want to work on and run `pp`. Press `Esc` to skip the appearance wizard if it opens.
2. In the `pp` input box, type `/login`, choose a provider, and follow the prompts. If you use an API key, skip login and edit `~/.pp/agent/models.yml` using the [model configuration example](docs/guide.md#model-catalog-modelsyml).
3. Type `/model` to select a model. Enter your question and press `Enter` to send it.

## Edit code in a conversation

Type `@` to pick a file or directory. In this repository, try asking `pp` to explain how a command works.

```text
Starting at @src/main.rs, trace how pp -p combines a prompt with piped input. Leave the code unchanged for now.
```

Once it answers, follow up in the same session.

```text
Check whether a test verifies that both inputs are preserved. Add one if needed, then run the relevant tests and report the results.
```

The default `manual` mode lets `pp` read workspace files. It asks for confirmation before writing files or running commands that require approval. For larger changes, start with a prompt like `/plan Split up the config loader while keeping existing configurations compatible`. Review the plan before deciding whether to run it.

| Action | In `pp` |
| --- | --- |
| Add instructions to the current task | Type the instructions and press `Enter` |
| Queue a task to run afterward | Type the task and press `Alt + Enter` (`⌥ + Enter` on macOS) |
| Cancel the running task | Press `Esc` |
| Start a session or find a previous one | `/new` or `/resume` |
| Get help or quit | `/help` or `/exit` |

Sessions are saved automatically by default. After exiting, run `pp -c` in your terminal to continue the most recently modified session, or `pp -r` to search and choose one.

## Use in scripts

`pp -p` combines piped input with your prompt, prints the result, and exits. By default, only `Read`, `Grep`, and `Glob` are available, which works well for code analysis and reviews.

```sh
# Save a review of unstaged changes to a file
git diff | pp -p -o review.md "Identify changes that could affect existing behavior and suggest how to verify them."

# Emit one JSON result with a two-minute timeout and no saved session
pp -p --mode json --timeout 2m --ephemeral "Find the test entry points and commands for this project."
```

Run `pp --help` for startup options or `pp doctor` to check your configuration and environment offline.

[Commands and shortcuts](docs/guide.md#commands-and-shortcuts) · [Permissions and sandboxing](docs/guide.md#tools-permissions-and-sandboxing) · [Extensions](docs/guide.md#extensibility) · [Development](docs/guide.md#development-and-verification)

---

Inspired by [Pi](https://github.com/badlogic/pi-mono), with model API support provided by [async-openai](https://github.com/64bit/async-openai).
