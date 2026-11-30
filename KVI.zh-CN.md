🇨🇳 简体中文 | [🇺🇸 English](KVI.md) | [🇪🇸 Español](KVI.es.md) | [🇷🇺 Русский](KVI.ru.md)

# KVI

KVI 是一个小巧、快速的终端文本编辑器，用 Rust 编写，灵感来自 `vi`/`vim`。它介于两者之间：比普通的 `vi` 更方便（内置主题、语法高亮、鼠标、自动换行、多文件），又比 Vim 轻量得多。它是 `uutils-extra` 的一部分，为 Kyanite Linux 设计，但可以在任何 Linux 终端中运行，包括 Android 上的 Termux。

它的第一条原则是**绝不丢失你的数据**：原子保存、备份、崩溃恢复，并且不会悄悄覆盖文件。

KVI 并不打算取代 Vim。它的目标是在你决定改用 Vim 或 Neovim 之前，完全满足日常工作的需要。

## 功能

- 与 Vim 相同的模式编辑：普通模式、插入模式和以 `:` 开头的命令。方向键和鼠标同样可用。
- 内置一种配色主题，灵感来自 Vim 的 `habamax`。
- 长行会自动换行，左侧有一小段边距，最后一列有一条淡淡的竖条（相当于 Vim 的 `colorcolumn`）。
- 同时打开多个文件：`kvi a.txt b.txt`，然后用 `:n` 和 `:N` 切换。
- 语法高亮（可选，默认关闭）。
- 二进制文件和非 UTF-8 文件会按字节原样打开和保存。
- 用于超大文件（GB 乃至 TB 级）的只读查看器，搜索迅速。
- 括号粘贴（bracketed paste）：粘贴的文本按字面插入，并作为一次撤销操作。
- 安全写入：原子保存、检测外部修改、备份以及自动崩溃恢复。
- 可选的 AI 补全：支持 OpenAI、Anthropic Claude、Google Gemini 或任何兼容 OpenAI 的服务器。
- 只需一条命令即可生成配置文件。

## 构建

```sh
cargo build --release                      # 可执行文件：target/release/kvi
cargo build --release --features syntax    # 带语法高亮
cargo test                                 # 运行测试
```

语法高亮是 Cargo 的可选特性（feature），使用 `syntect` 库。如果你的 `Cargo.toml` 把它列在 `default` 中，那么直接运行 `cargo build --release` 就会包含它，而 `--no-default-features` 会去掉它。没有它时，`--syntax` 和 `:syntax on` 只会显示一条提示。

## 快速上手

```sh
kvi file.txt                 # 打开一个文件
kvi a.txt b.txt c.txt        # 打开多个文件
kvi +120 file.txt            # 打开并跳到第 120 行
kvi -b firmware.bin          # 强制使用二进制（按字节）模式
kvi --view huge.log          # 强制使用只读查看器
kvi --help                   # 完整帮助
kvi --config-demo            # 打印完整的示例配置文件
kvi --config-path            # 打印配置文件所在位置
```

## 按键

### 普通模式

| 按键 | 作用 |
|---|---|
| `h j k l`、方向键 | 移动光标 |
| `w` `b` | 下一个 / 上一个单词 |
| `0` `^` `$` | 行首 / 第一个非空白字符 / 行尾 |
| `gg` `G` | 第一行 / 最后一行 |
| `H` `M` `L` | 屏幕顶部 / 中部 / 底部 |
| `PageUp` `PageDown`、鼠标滚轮 | 滚动 |
| 鼠标点击 | 放置光标 |
| `i` `a` `I` `A` `o` `O` | 进入插入模式 |
| `x` `dd` `dw` `d0` `d$` `dgg` `dG` | 删除 |
| `cw` `cc` `ciw` `c$` `C` `D` `s` `S` | 修改 |
| `r` `J` | 替换一个字符 / 合并行 |
| `yy` `p` `P` | 复制行 / 粘贴到后面 / 粘贴到前面 |
| `v` `V`，然后按 `y` 或 `d` | 选择字符 / 整行，复制或删除 |
| `u` `Ctrl-R` `.` | 撤销 / 重做 / 重复上一次修改 |
| `/` `?` `n` `N` `*` `#` | 搜索（正则表达式） |
| `m` | 设置标记 |
| `:` | 命令行 |

### 插入模式

| 按键 | 作用 |
|---|---|
| `Esc` | 返回普通模式 |
| 方向键、`Home`、`End`、`PageUp`、`PageDown`、`Backspace`、`Delete` | 移动和删除 |
| `Insert` | 切换插入 / 覆盖 |
| `Tab` | 补空格到下一个制表位（见 `tabstop` 和 `expandtab`） |
| `Ctrl-V` 加一个键 | 按字面插入该键：`Ctrl-V Tab`（真正的制表符）、`Ctrl-V Enter`（`^M`） |
| `Ctrl-V x41` | 插入字节 `0x41` |
| `Ctrl-V u00e9` | 插入 Unicode 字符 U+00E9 |
| `Ctrl-S` | 保存 |
| `Ctrl-N`、`Ctrl-Y`、`Ctrl-E` | 向 AI 请求补全 / 接受建议 / 放弃建议 |

## 命令

| 命令 | 作用 |
|---|---|
| `:w [文件]`、`:w! [文件]` | 保存（`!` 跳过安全检查） |
| `:q`、`:q!` | 退出 / 放弃修改并退出 |
| `:wq`、`:x` | 保存并退出 |
| `:e 文件` | 打开文件 |
| `:ls` | 列出已打开的文件 |
| `:n` `:N` | 下一个 / 上一个文件（也可用 `:next`、`:prev`、`:first`、`:last`） |
| `:bn` `:bp` `:buffer N` | 下一个 / 上一个缓冲区，跳到第 N 个缓冲区 |
| `:120`（任意数字） | 跳到该行 |
| `:s/re/新内容/g`、`:%s/re/新内容/g` | 替换当前行 / 整个文件 |
| `:noh` | 清除搜索高亮 |
| `:set` | 显示设置；`:set 选项` 或 `:set 选项=值` 修改其中一项 |
| `:saveconfig` | 把设置写入配置文件 |
| `:syntax on`、`:syntax off`、`:syntax info` | 语法高亮；`info` 显示检测到的语法 |
| `:readonly`、`:writable` | 把缓冲区标记为只读 / 可写 |
| `:recover`、`:recover-as 文件`、`:recover-discard` | 崩溃恢复 |
| `:help` | 简短提示 |

## 多个文件

`kvi a.txt b.txt` 会把每个文件打开为一个缓冲区。`:n` 切换到下一个文件，`:N` 切换到上一个文件；到头后不会循环。`:ls` 列出它们，状态栏会显示 `buf 1/2`。切换时已修改的缓冲区会保留，只要有任何一个缓冲区存在未保存的修改，`:q` 就不会退出。

## 配置

KVI 会读取 `~/.kvi/config`（或 `$KVI_HOME/config`）。要生成一个包含全部选项、带注释的完整文件：

```sh
mkdir -p ~/.kvi && kvi --config-demo > ~/.kvi/config
```

文件中每行一个 `键=值`；以 `#` 开头的是注释。示例中未被注释的行是**默认值**；没有固定默认值的选项则以注释形式给出。

| 选项 | 默认值 | 含义 |
|---|---|---|
| `tabstop` | `2` | 制表符和 Tab 键的宽度（1 到 16） |
| `expandtab` | `on` | Tab 插入空格（`off`：插入真正的制表符）。Makefile 和 `*.go` 始终使用真正的制表符 |
| `number` | `off` | 显示行号 |
| `wrap` | `on` | 自动换行（`off`：水平滚动） |
| `bar` | `on` | 最后一列的淡色竖条 |
| `columns` | `auto` | 文本宽度：`auto`（终端宽度，无法检测时为 87）或 20 到 500 的数字 |
| `syntax` | `off` | 语法高亮 |
| `syntax_max_lines` | `200000` | 超过这一行之后不再高亮 |
| `max_file_mb` | 自动 | 在编辑器中打开的最大文件。自动：可用内存的 1/24，介于 32 到 256 MB 之间 |
| `chunk_mb` | `4` | 大文件查看器的缓存块大小（1 到 1024） |
| `ai_provider` | （空） | `openai`、`anthropic` 或 `gemini`；为空时根据 `ai_url` 自动判断 |
| `ai_url` | （空） | API 地址；为空时使用提供商的官方地址；`{model}` 会被替换为 `ai_model` |
| `ai_model` | （空） | 模型名称（`anthropic` 和 `gemini` 必须设置） |
| `ai_tokens` | `256` | 单次建议的最大 token 数 |
| `ai_key_env` | （空） | 保存 API 密钥的环境变量名称 |

在编辑器中，`:set` 只修改当前会话的设置，`:saveconfig` 会把 `tabstop`、`expandtab`、`number`、`wrap`、`bar`、`columns` 和 `syntax` 写入文件。你的注释和其他行都会保留。

## 界面布局

长行会按文本宽度自动换行。左侧有一列边距（相当于 Vim 的 `foldcolumn=1`），最后一列有一条淡色竖条（相当于 `colorcolumn`）。

竖条只会出现在没有文字的单元格中。当换行后的某一行占满整行时，文字会盖住竖条；当某一行显示出竖条时，说明这一行到此结束。这样就很容易判断一行是否在下一行继续。

`columns=auto` 会自适应终端宽度，无法检测宽度时回退为 87 列。`:set columns=87` 可固定宽度；如果它比终端窄，屏幕其余部分保持空白。`:set nobar` 隐藏竖条，`:set nowrap` 切换为水平滚动。

## 语法高亮

需要使用带 `syntax` 特性的构建，默认关闭。可通过 `--syntax`、`:syntax on` 或 `syntax=on` 启用。配色朴素，灵感来自 habamax。如果某个文件没有高亮，可用 `:syntax info` 查看检测到了哪种语法（或没有检测到任何语法）。

内置的语法集合可能无法覆盖所有语言；部分扩展名会映射到最接近的语言（例如 TypeScript 对应 JavaScript，Kotlin 对应 Java），未知格式则显示为纯文本。高亮绝不会修改文件，也不会妨碍编辑。为保证速度，超过 `syntax_max_lines` 行后会停止高亮。

## 二进制文件

包含 NUL 字节、无效 UTF-8 或混合换行符的文件会以**按字节原样**的方式打开，而不是被拒绝：状态栏会显示 `[binary]`，控制字节显示为 `^@`、`^M`、`^[`，无效字节显示为 `<ff>`。保存时文件会被原样写回，不会改变编码或换行符。`-b` 可对任何文件强制使用此模式。在插入模式下，`Ctrl-V xHH` 可插入一个字节。

## 大文件

编辑时需要把整个文件载入内存，因此编辑器受 `max_file_mb` 限制。更大的文件（或使用 `--view` 时的任何文件）会在**只读查看器**中打开，它从不把整个文件载入内存。它只在内存中保留第一个块、最后一个块和光标附近的少量块，其余内容按需从磁盘读取。GB 乃至 TB 级的文件可以瞬间打开。

| 按键 | 作用 |
|---|---|
| `j` `k`、方向键、鼠标滚轮 | 按行滚动 |
| `Space` / `b`、`PageDown` / `PageUp` | 按页滚动 |
| `d` / `u` | 向下 / 向上滚动半页 |
| `g` / `G` | 文件开头 / 结尾 |
| `h` / `l` | 横向滚动 |
| `/` `?` | 向前 / 向后搜索（正则表达式） |
| `n` `N` | 下一个 / 上一个匹配，从当前位置继续 |
| `:120` | 跳到第 120 行（十六进制视图中：跳到第 120 字节） |
| `:0x1F00` | 跳到某个字节偏移 |
| `:50%` | 跳到文件的某个百分比位置 |
| `:$` | 文件末尾 |
| `x` | 切换到十六进制视图并切换回来 |
| `q` | 退出查看器 |

用 `/文本` 搜索后反复按 `n`，搜索会从上一个匹配处继续，因此即使在超大文件中，在结果之间跳转也依然很快。长时间的扫描会显示进度，按任意键即可取消。匹配项会被高亮。扫描速度取决于磁盘和正则表达式。

查看器显示的是字节偏移和百分比，而不是行号；它没有语法高亮，匹配也不能跨越多行。

## AI 补全

在插入模式下，按 `Ctrl-N` 请求补全，按 `Ctrl-Y` 接受，按 `Ctrl-E`（或任意其他键）放弃。请求在后台运行，因此编辑器永远不会卡住。如果期间你移动了光标或修改了该行，建议会被丢弃。接受建议后可以一次性撤销。

支持的 API：OpenAI 以及任何兼容 OpenAI 的服务器（OpenRouter、Groq、Mistral、DeepSeek、Ollama、llama-server 等）、Anthropic Claude 和 Google Gemini。`~/.kvi/config` 示例：

```ini
# OpenAI
ai_provider=openai
ai_model=你的模型名称

# Anthropic Claude
ai_provider=anthropic
ai_model=你的模型名称

# Google Gemini
ai_provider=gemini
ai_model=你的模型名称

# 任何兼容 OpenAI 的服务器，本地或远程
ai_url=http://127.0.0.1:8080/v1/chat/completions
```

API 密钥从环境变量读取，绝不从配置文件读取：`KVI_AI_KEY`（优先于一切）、`ai_key_env` 指定的变量，或者 `OPENAI_API_KEY`、`ANTHROPIC_API_KEY`、`GEMINI_API_KEY`。请在启动 KVI 之前先导出它。

`https` 地址通过系统的 `curl` 访问（KVI 本身不含 TLS 代码，因此可执行文件保持很小）；普通的 `http` 地址（例如本地服务器）无需 `curl` 即可使用。光标前约 150 行和光标后约 50 行内容会发送到你配置的地址。对于回答前会先“思考”的模型，请调大 `ai_tokens`。

## 恢复与备份

KVI 保存的所有内容都位于 `~/.kvi/`（或 `$KVI_HOME/`），而不在你的文件旁边：

```text
~/.kvi/config
~/.kvi/file_backups/recovery/    未保存工作的恢复数据
~/.kvi/file_backups/backups/     你保存过的文件的历史版本
~/.kvi/file_backups/metadata/    每份恢复数据对应哪个文件
```

唯一会在你的文件旁创建的是用于原子写入的短暂临时文件 `.名称.kvi-tmp-*`。

- 保存是原子的，会检测其他程序所做的修改，并把上一个版本保存在 `backups/` 中（保留最新的 20 份，更早的只有在超过 7 天后才会清理）。
- 未保存的工作会自动保存。打开某个文件时，如果其恢复数据与磁盘上的文件一致，恢复数据会载入缓冲区并标记为已修改，原文件不会被改动；按 `u` 可回到磁盘上的文本。
- 如果文件在此期间已被修改，则不会载入也不会删除任何内容。`:recover` 会显示相关信息，并在替换之前征求确认，同时还会列出未打开文件的恢复数据。
- `:q!` 会删除你明确放弃的那些缓冲区的恢复数据。

## 环境变量

| 变量 | 含义 |
|---|---|
| `KVI_HOME` | 用来代替 `~/.kvi` 的目录 |
| `KVI_MAX_FILE_MB` | 覆盖 `max_file_mb` |
| `KVI_AI_KEY` | AI 补全使用的 API 密钥 |
| `OPENAI_API_KEY`、`ANTHROPIC_API_KEY`、`GEMINI_API_KEY` | 各提供商的密钥 |

## 限制

- 编辑受内存限制（`max_file_mb`）；更大的文件只能在只读查看器中查看。
- 每一步撤销都是缓冲区的完整副本，因此对于非常大的缓冲区，撤销步数会减少（最终会被禁用，并显示为 `[no undo]`）。
- 不支持 LSP。
- 超过 `max_file_mb` 的文件无法编辑，只能查看和搜索。
