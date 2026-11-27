# ncm-tui

网易云音乐终端客户端。界面按 Vim 的使用习惯组织，元数据与登录由
[`ncm-api-rs`](https://github.com/SPlayer-Dev/ncm-api-rs) 提供，播放交给本机
`mpv`。项目不写快捷键配置文件，也不提供设置界面。

## 运行

需要 Rust/Cargo、支持真彩色的终端、`mpv`，以及访问网易云音乐的网络。不需要
Node.js，也不需要官方开放平台 API key。

```sh
cargo build --release
./target/release/ncm-tui --login
./target/release/ncm-tui
./target/release/ncm-tui --no-resume  # 忽略上次保存的播放队列
./target/release/ncm-tui --headless   # 无 TUI，见“无头模式”
```

`--login` 输出二维码。用网易云音乐 App 扫码后，会话 cookie 写入
`$XDG_STATE_HOME/ncm-tui/cookie`（默认
`~/.local/state/ncm-tui/cookie`），权限为 `0600`。TUI 不索取 API key，也不运行
交互式凭据向导。

已有 CNMPlayer 会话时可显式导入：

```sh
./target/release/ncm-tui --import-session ~/.config/cnmplayer/auth/session.toml
```

导入器接受 CNMPlayer 的 `cookie = "..."` TOML 行或纯 cookie 文件，要求包含
`MUSIC_U`，只把会话 cookie 写入同一个 `0600` 状态文件；不会在每次启动时读取
CNMPlayer 配置。

没有登录时仍以匿名设备启动：搜索、日推、歌词、专辑/歌单读取和播放地址可用；
喜欢歌曲、收藏歌单、收藏专辑和账号相关日推需要扫码登录。也可用 `NCM_COOKIE`
直接提供 cookie 字符串，不落状态文件。

网易云接口属于非官方接口，可能随时变化。仅用于个人、合法的访问；不要启用解锁
或绕过限制功能。

## 键位

| 键                                                       | 动作                                                                 |
| -------------------------------------------------------- | -------------------------------------------------------------------- |
| `gt` / `gT`、`{n}gt`、`Tab` / `Shift+Tab`、`1`–`5`、`?`  | 循环/直达标签、`?` 打开帮助                                          |
| `h` / `l`、`j` / `k`、`Enter`                            | 聚焦左栏/主区、移动选择、打开或播放                                  |
| `gg` / `G`、`{n}gg` / `{n}G`、`Ctrl+u` / `Ctrl+d`        | 首行/末行或第 n 行、半页上/下                                        |
| `/`、`n` / `N`、`g.`                                     | 跳转当前中间内容、重复上/下一次匹配、跳到当前播放行                  |
| `:`、`Esc`、`Ctrl+c`                                     | 命令行、取消/返回、任意模式下退出                                    |
| `Space`、`[` / `]`、`+` / `-`、`Left` / `Right`、`{n}`   | 播放/暂停、切歌、音量、前进/后退 5 秒；计数作用于移动、切歌和调节    |
| `z`（`i` / `a` 兼容）                                      | 进入 `ZEN` 沉浸模式（全屏大封面与居中歌词；`z` / `Esc` 退出）      |
| `h` / `l`、`j` / `k`、`H` / `L`、`Tab`（`ZEN`）          | 上一首/下一首、音量下/上、快退/快进 5 秒、切换封面/歌词面；`v` 详情、`?` 帮助、`z` / `Esc` 退出 |
| `Ctrl+a`、`D`、`J` / `K`                                 | 追加选中歌曲或整个专辑/歌单、队列删行、队列上/下移                   |
| `x`、`y` / `Enter`、`n` / `Esc`                          | 请求清空队列、确认或取消                                             |
| `d`、`u`                                                 | 在歌单页刷新日推、收藏                                               |
| `A`、`gA`、`v`、`f`、`F`、`Esc`                         | 打开选中歌曲的专辑、打开当前播放歌曲的专辑、查看歌曲详情弹层、喜欢选中歌曲、收藏打开的专辑、离开专辑视图/弹层 |
| `r`、`?`、`q`                                            | 刷新、帮助、退出（Help 页内 `q` 先返回上一页，`Ctrl-c` 退出） |

`g` 是命名空间前缀：`gg` 跳首行、`gt`/`gT` 切标签、`g.` 跳到当前播放行、`gA` 跳到当前播放歌曲的专辑；
单独按 `g` 超时后不做任何事。`{count}` 计数以 `6`–`9` 或前导 `0` 开头，
例如 `03j` 下移三行、`03gt` 切到第 3 个标签、`02G` 跳到第 2 行。
底栏在模式标记后显示尚未完成的计数/前缀；此时按 `Esc` 只清空输入缓冲，
不会关闭专辑视图或设置面板。

`ZEN` 是唯一沉浸控制模式，用 `z` 进入（同时保留 `i` / `a` 作为普通模式下的兼容入口，不影响 `/` 或 `:` 输入框键入字母），用 `z` 或 `Esc` 退出并恢复进入前的页面与选中项。模式内隐藏导航栏、列表与右侧栏，展示大封面、标题与爱心、垂直居中滚动歌词、进度与音量，按 `Tab` 可在歌词分栏面与居中封面面之间切换；`h`/`Left`/`[`、`l`/`Right`/`]` 切换上一首/下一首，`j`/`Down`/`-`、`k`/`Up`/`+` 调整音量，`H`/`L` 快退/快进 5 秒，`Space` 切换播放/暂停，`f` 切换当前歌曲爱心，`v` 打开详情弹层（`Esc` 返回 Zen），`?` 打开帮助页（`q`/`Esc` 返回 Zen）。

`/` 是当前中间栏的跳转工具：在队列、收藏歌单、收藏专辑中按标题/详情定位并移动
选择；在 Now 页搜索歌词并跳转到对应时间。成功跳转后 `n`/`N` 在同一列表或歌词中
循环查找下一个/上一个匹配。歌曲搜索只走左侧导航的 Search 页（`2`），不会因为
在其他页面按 `/` 而发起歌曲搜索。`Enter` 播放可用歌曲或打开歌单，灰显歌曲不可
播放。

`A` 打开光标选中歌曲的专辑（Now 页或没有选中歌曲时回退到当前播放歌曲），`gA`（或 `:album current`）明确打开当前播放歌曲的专辑；专辑
视图使用右侧专辑封面，`F` 收藏打开的专辑，`Esc` 回到收藏专辑。播放状态缺少专辑
ID 时，后端先通过 cloudsearch 专辑查询解析，再请求专辑曲目。

`f` 切换光标选中歌曲的爱心；在已知喜欢集合时会乐观更新列表行、弹层与头部爱心，写入失败时自动回滚。已喜欢为红色 `♥`，未喜欢在头部/弹层显示 `♡`（列表行仅显示红色 `♥` 以减少视觉噪声）。列表顶部在聚焦歌曲时显示单行“聚焦歌曲详情”（标题、艺人、专辑、时长、是否可播放）；按 `v` 打开居中详情弹层（显示封面、完整信息、来源与喜欢状态），`Esc` 或 `v` 关闭。

在队列页用 `D` 删除选中行，`J`/`K` 上/下移；删除正在播放的歌曲会自动接着播放
下一首。`Ctrl+a` 在歌曲行追加单曲，在收藏歌单/搜索歌单/收藏专辑行追加整个集合。
`:` 命令行支持 `:q`/`:quit`/`:qa`、`:tab <1–6>`、`:play`、`:pause`、
`:next [n]`、`:prev [n]`、`:vol <0–100>`、`:vol +5`/`-5`、`:seek <秒>`、
`:seek +10`/`-10`、`:search <查询>`、`:playlist <查询>`、`:daily`、`:liked`、
`:library`、`:album`、`:album current`、`:add`、`:clear`、`:like`、`:fav`、`:now`、`:queue`、
`:lists`、`:albums`、`:help`、`:back`、`:zen`、`:login`、`:setup`、`:refresh`。
命令行和搜索框支持 `Ctrl-u`、`Ctrl-w`、`Ctrl-a`、`Ctrl-e`、`Ctrl-k`，
`Up`/`Down` 翻阅本次会话历史，`:` 模式下 `Tab` 补全命令名。`Ctrl+c` 在任何
模式都直接退出。

## 无头模式

不启动 TUI，启动一个独立的后端、队列和 mpv 进程，通过本地 Unix socket 接受 CLI
控制。它不能接管正在运行的 TUI；两者是独立实例。适合状态栏、热键脚本、cron 或
远程 SSH 会话。headless 不会自动开始日推，需显式执行 `ctl daily`。

```sh
# 终端 1：启动无头 daemon，进程保持运行
ncm-tui --headless

# 终端 2：控制
ncm-tui ctl status
ncm-tui ctl daily
ncm-tui ctl search "关键词"
ncm-tui ctl list
ncm-tui ctl select 0
ncm-tui ctl open
ncm-tui ctl quit
```

`--daemon` 是 `--headless` 的别名。`ctl` 每次连接只发送一条命令，并输出一行 JSON；
daemon 返回失败时输出 `{"ok":false,"error":"..."}` 并返回非 0，socket 无法连接时
输出普通错误文本。常用命令：

| 命令 | 作用 |
| --- | --- |
| `status` | 当前歌曲、播放状态、进度、音量、爱心、队列位置 |
| `list` | 当前页面的行（歌曲、歌单或专辑） |
| `play` / `pause` / `toggle` | 播放、暂停、切换 |
| `next` / `prev` | 下一首、上一首 |
| `volume <0-100>` / `seek <秒>` | 设置音量、跳转进度 |
| `like` | 切换当前歌曲爱心 |
| `favorite` | 收藏当前打开的专辑 |
| `add` | 添加选中项到队列；`add album <序号>` / `add playlist <查询|序号>` 追加整张 |
| `remove [序号]` / `clear` | 删除选中或指定队列项 / 清空队列 |
| `move <from> <to>` / `queue-up` / `queue-down` | 移动队列项 |
| `search <查询>` | 搜索歌曲并列出结果；结果可能仍在加载，查看 `pending` |
| `playlist <查询>` | 搜索歌单并列出结果 |
| `daily` / `liked` / `album [current]` | 开始日推 / 喜欢的音乐 / 打开选中或当前专辑 |
| `library` | 同 `playlists`，切换并列出页面 |
| `queue` / `playlists` / `albums` / `now` | 切换并列出页面 |
| `tab <1-6>` | 切换到指定页面 |
| `select <从 0 开始的序号>` | 选择当前页面的行 |
| `goto <从 0 开始的序号>` | 跳转到当前页面的指定行 |
| `current` | 跳到正在播放的行 |
| `open` / `enter` / `back` | 播放选中的歌曲、歌单或整张专辑 / 关闭专辑页 |
| `up` / `down` / `first` / `last` | 移动选择 |
| `next-match` / `prev-match` | 重复上一次搜索跳转 |
| `quit` | 停止 daemon 并清理 socket |

例如搜索后播放第一首：

```sh
ncm-tui ctl search "artist title"
ncm-tui ctl select 0
ncm-tui ctl open
```

`socket` 默认位于 `$XDG_RUNTIME_DIR/ncm-tui.sock`；没有 runtime 目录时退回
`$XDG_STATE_HOME/ncm-tui/ncm-tui.sock`（再退回 `~/.local/state/ncm-tui/`）。可用
`NCM_TUI_SOCKET` 指定其他路径；cron 等没有 `XDG_RUNTIME_DIR` 的环境应显式设置它
和 daemon 保持一致。socket 和新建的直接父目录权限分别为 `0600`/`0700`，只监听
本机 Unix socket，不开放网络端口。`ctl` 不会自动启动 daemon，需要先运行
`--headless`；同一 socket 只允许一个 daemon。

## 播放规则

每个本地日历日第一次启动时，若没有可恢复的上次会话队列，则按顺序播放日推：重建队列，从第一首开始。最后一
首日推结束后，切换到“喜欢的音乐”歌单并随机播放。当天标记位于
`$XDG_STATE_HOME/ncm-tui/last-daily`（默认
`~/.local/state/ncm-tui/last-daily`），属于运行状态，不是用户配置。

退出时会将当前队列、曲目序号、播放进度、音量与歌单来源原子写入
`$XDG_STATE_HOME/ncm-tui/session.json`（不保存 cookie 或音频直链）。下次启动时若存在有效会话，默认以暂停状态恢复（提示 `Resumed last session · Space to play`），按 `Space` 继续播放；传入 `--no-resume` 可跳过恢复。

| 来源       | 模式                         |
| ---------- | ---------------------------- |
| 日推       | 顺序，结束后随机播放喜欢歌单 |
| 喜欢的音乐 | 随机                         |
| 收藏歌单   | 顺序                         |
| 收藏专辑   | 顺序                         |

顺序来源使用后端队列顺序。喜欢歌单由 TUI 在本地打乱：拉取曲目、清空队列、播放
一首随机曲，当前曲结束后再随机选下一首。手动选择其他歌曲或开始其他来源会取消
本次随机会话。

日推到喜欢歌单的接力只观察日推最后一首；提前结束某一首日推不触发。日推过程中
手动切歌会取消接力。当天标记在日推开始播放时写入，因此同一天不会再次强制日推。

网络卡顿时，若后端报告正在播放但进度连续五秒不前进，或 `state` 请求超时，TUI
发送暂停、底栏显示 `buffering`，四秒后用 `resume` 探测；进度恢复后清除缓冲状态。
手动播放/暂停、切歌、定位或开始其他歌曲都会取消自动缓冲状态。

## 界面

最小可用尺寸为 100×30。120×36 时（左栏标签实际在主体区垂直居中，示例省略上下留白）：

```text
──────────────────────────────────────────────────────────────────────────
  1  now       NOW PLAYING                             ALBUM
  2  search    ♥ 晴天                                  ██████████
  3  queue       周杰伦 · 叶惠美                       ██████████
  4  playlists                                         ██████████
  5  albums    ━━━━━━━━━━━╸────────────  1:24          PLAYLIST
  ?  help      lyrics line                             ██████████
               next lyric line                         ██████████
NORMAL  · playing  03/12  1:24/4:27  100%  FOCUS main  ? help
```

- 不设独立顶栏，保留顶部分隔线；后端未就绪或错误状态在底栏、错误反馈区与 Help 横幅中可见。
- 三栏采用水平居中主区（约占终端宽度 50%、至少 46 格），左右各留 2 格外部 gutter 与 2 格栏间距，左右侧栏宽度随主区对称自适应（最小 13 格以完整显示 `playlists` 等全部标签，右侧封面最大 34 格）。左栏内容在左栏内水平居中，6 个标签在主体高度内垂直居中；左侧编号、标签红/灰状态，不画尾线。标签为 Now、Search、
  Queue、Playlists、Albums，`?` 打开 Help。Playlists 包含日推、喜欢的音乐、收藏
  歌单与显式 `:playlist` 搜索；Albums 包含收藏专辑和专辑曲目视图。
- 播放中的歌曲或正在播放的收藏/搜索歌单行前显示 `>`（独立单列不重叠）；已喜欢歌曲在时长前独立 2 列槽位显示红色 `♥`；手动播放单曲、清空队列或
  切换到其他来源时标记同步清除。`ALBUM` 面板在 Albums 页跟随选中的收藏专辑或
  打开的专辑，其他页跟随当前播放歌曲的专辑封面。
- 中间为主区：`NOW PLAYING` 小标签、歌曲标题、歌手 · 专辑、细进度线、居中滚动歌词视窗（显示上一句/当前高亮/下一句）；
  搜索/队列/列表/帮助替换下半区，头部仍保留当前歌曲上下文；按 `v` 打开带暗化背景遮罩的 `TRACK INFO` 详情弹层并抑制底层封面渲染以防闪烁。
- 右侧 100 列以上显示 `ALBUM` 和 `PLAYLIST` 两块无边框封面（宽度随三栏居中自适应、单图与双图均水平居中、不裁切方形主体）；`PLAYLIST` 仅在当前上下文有歌单且有封面时出现，没有封面时 `ALBUM` 占满右栏。封面优先使用终端图像
  协议；无协议或请求失败时退回真彩色半块字符，不会留空。
- 86–99 列：只保留 `ALBUM` 封面；歌单封面和主区行内封面让位。
- 底栏为固定列宽：模式胶囊、待处理槽、播放状态、队列位置、已播/总时长、音量、
  `? help`。字段宽度固定，异步状态只在预留槽内变化，不推动整行。
- `NORMAL` 为中性灰；`ZEN` 底栏使用浅灰胶囊并显示控制提示，异步状态与错误标记仍保留在底栏/内容反馈区。歌曲
  已喜欢显示红色 `♥`，未喜欢显示灰色 `♡`，未取得点赞状态时不显示心形。
- 85 列以下不显示右侧封面，列表页不再插入行内封面；Now 页使用行内封面。低于
  80 列改为单列和水平标签。
- 普通模式底栏固定显示 `FOCUS rail` / `FOCUS main`；左栏焦点标签使用红底和 `▌`，
  主区焦点行使用浅底色和红色 `▌`，选中行与当前播放行重合时仍可区分。

配色：背景 `#060606`、正文 `#ededed`、弱化 `#7d7d7d`、细线 `#2a2a2a`、强调
`#ff3e3e`、暗强调 `#8f2b2b`。只使用终端等宽字体；用粗细和细线区分层级，不用
卡片边框。

## 封面

封面通过 `ratatui-image` 使用 Kitty 图形协议输出高分辨率图片。启动时探测终端；
Ghostty/Kitty 环境会优先 Kitty 协议，其他终端按能力使用 Sixel、iTerm2 或半块
字符。`NCM_TUI_IMAGE_PROTOCOL=halfblocks` 可强制回退。

每张封面保留 512×512 显示图和 64×64 采样图；共享 LRU 封面缓存（容量 64）按专辑/封面 URL 去重，并在队列变化与切歌时由有限并发的后台线程池预取当前与后续 2–3 首封面。命中缓存时立即切换显示，未命中时保留上一张封面并在标签旁显示轻量加载标记直到新图到达；预取失败静默，缺失时使用基于标题/歌单名哈希的过程化封面。

## Vim/Neovim 键位桥

启动时从当前环境发现配置，不假设固定的 `nvim` 路径：

1. `$HOME/.vimrc`，然后 `$HOME/.vim/vimrc`
2. 设置时的 `$MYVIMRC`
3. `${XDG_CONFIG_HOME:-$HOME/.config}/vim/vimrc`
4. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.vim`
5. `${XDG_CONFIG_HOME:-$HOME/.config}/${NVIM_APPNAME:-nvim}/init.lua`

选择是排他的：存在 Neovim 配置时，它是唯一来源，`.vimrc` 被忽略；Neovim 内
`init.lua` 优先于 `init.vim`。只有没有 Neovim 配置时才读取 Vim 配置。后出现的
配置覆盖先前配置中的相同键序列，以及 `mapleader` / `timeoutlen`。

静态读取之后，当选中编辑器的配置文件存在且可执行文件在 `PATH` 中时，只执行一次
运行时查询：

```text
vim -es -Nu <vimrc> -i NONE -n -c '<query>' -c 'qa!'
nvim --headless -c '<query>' -c 'qa!'
```

Vim 使用 `maplist()`，Neovim 使用 `vim.api.nvim_get_keymap("n")`。查询返回普通
模式映射、静态 RHS、有效 `timeoutlen` 和 `mapleader`，能覆盖被 source 的文件与
插件 `config` 函数。该查询会执行用户的编辑器配置，副作用与正常启动编辑器相同；
超时 3 秒，失败则回退静态解析。设置 `NCM_TUI_NO_VIM_RUNTIME=1` 可跳过运行时查询。

静态解析只读取入口文件，不扫描 `lua/**` 或插件目录；入口文件缺失是正常情况。
单文件上限 2 MiB，解析映射上限 500 条。未知键写法、格式错误和超限计入 warning；
不支持或无法静态解释的映射计入 ignored。运行时查询成功时 Help 显示
`vim runtime` 或 `nvim runtime`。

### 支持语法

Vimscript 普通模式映射：

- `map`、`nmap`、`nnoremap`、`noremap`（只取普通模式部分；不含 `map!`）
- 忽略 `xnoremap`、`vnoremap`、`snoremap`、`onoremap`、`inoremap`、
  `cnoremap`、`tnoremap`、`lnoremap`、`noremap!` 等
- 去除 `<silent>`、`<script>`、`<nowait>`、`<unique>` 属性
- 跳过含 `<buffer>` 或 `<expr>` 的映射
- LHS 支持 `<Leader>`、`<LocalLeader>`、`<C-x>`、`<S-x>`、`<A-x>`、`<M-x>`、
  `<CR>`、`<Esc>`、`<Tab>`、`<S-Tab>`、`<Space>`、`<lt>`、`<Bslash>`、
  `<Bar>`、方向键、功能键
- RHS 必须是静态字符串；跳过 `:call`、`<SID>`、`<Plug>`、`<SNR>`

Lua 只解析静态 `vim.keymap.set(...)` 与 `vim.api.nvim_set_keymap(...)`，支持把
函数赋给别名：

```lua
local map = vim.keymap.set
local km = vim.api.nvim_set_keymap
map("n", "<leader>q", "<cmd>q<cr>", { desc = "Quit" })
```

- 模式为 `"n"`/`"normal"`，或包含它们的表；跳过不含普通模式的模式和 `"!"`
- 跳过 `opts.buffer = true` 与 `opts.expr = true`
- RHS 必须是 Lua 字符串字面量；函数 RHS 不解释函数体
- 支持单/双引号、长括号字符串、转义引号；字符串/表/函数内的逗号不当作参数分隔
- `vim.g.mapleader`、`vim.g.maplocalleader` 设置 leader；`.vimrc` 中的
  `let mapleader=" "` / `let g:mapleader=" "` 也支持；默认 leader 为 `\`
- `set timeoutlen=N`、`vim.opt.timeoutlen = N`、`vim.o.timeoutlen = N` 设置序列
  超时，最后一个值生效，限制在 50–1000 ms，默认 300 ms
- 不执行变量、拼接、`require` 或函数调用

键序列归一化为 `(KeyCode, KeyModifiers)`，长度 1–8：

- ASCII 大写字母：小写字符 + SHIFT
- ASCII 小写字母带 SHIFT：小写字符 + SHIFT
- `<S-Tab>`：BackTab（或统一为 Tab + SHIFT）
- `<CR>`/`<Enter>`：Enter；`<Esc>`：Esc；`<Space>`：空格字符
- `<C-d>`：字符 `d` + CONTROL；`<C-Up>`：Up + CONTROL
- `?`、`:`、`!`、`|` 等为普通可打印字符，忽略隐式 SHIFT
- `<Leader>` 展开为当前 leader；未知 `<...>` 写法丢弃整个映射并记 warning

只识别有 TUI 对应动作的 RHS。先去掉 `<cmd>`/`<Cmd>`、前导 `:`、尾部
`<CR>`/`<cr>`，移动命令允许尾随 `zz`、`zv`、`z.`，然后按表映射：

| Vim RHS                                       | TUI 动作               |
| --------------------------------------------- | ---------------------- |
| `j`、`gj`、`<Down>`                           | 下移                   |
| `k`、`gk`、`<Up>`                             | 上移                   |
| `gg`                                          | 首行                   |
| `G`                                           | 末行                   |
| `<C-d>`                                       | 下翻半页               |
| `<C-u>`                                       | 上翻半页               |
| `gt`、`:tabnext`、`:tabn`、`<cmd>tabnext<cr>` | 下一标签               |
| `gT`、`:tabprevious`、`:tabp`、`:tabprev`     | 上一标签               |
| `:tabnext N`、`:tabn N`、`Ngt`                | 跳到第 N 个标签（1–6） |
| `:wincmd h`、`<C-w>h`                         | 聚焦左栏               |
| `:wincmd l`、`<C-w>l`                         | 聚焦主区               |
| `/`                                           | 跳转当前中间列表       |
| `:`                                           | 打开命令行             |
| `:q`、`:quit`、`:qa`、`:qall`、`<cmd>q<cr>`   | 退出                   |
| `?`                                           | 帮助                   |

不映射裸 `q`（Vim 中记录宏）、`n`/`N`（搜索下一个/上一个）、buffer、窗口缩放、
插件、注释、诊断或文件命令。不根据 `desc` 文本臆造音乐专用映射。

合并规则：

1. 从默认键位开始。
2. 加入静态用户绑定，再加入选中编辑器的运行时绑定。
3. 同一 LHS：动作相同不改变，动作不同则用户绑定替换默认。
4. 前缀或扩展关系保留两者，用 `timeoutlen` 做序列匹配。
5. 用户把默认键映射到无法识别的命令时，不删除默认键，只记 ignored。

示例：

```vim
let mapleader=" "
nnoremap <silent> <Leader>tn :tabn<CR>
nnoremap <silent> <Leader>tp :tabp<CR>
nnoremap <silent> <Leader>q  :q<CR>
nnoremap <silent> <Leader>h  :wincmd h<CR>
nnoremap <silent> <Leader>l  :wincmd l<CR>
```

```lua
vim.g.mapleader = " "
vim.opt.timeoutlen = 200
local map = vim.keymap.set
map("n", "<C-d>", "<C-d>zz")
map("n", "<C-u>", "<C-u>zz")
map("n", "<leader>q", "<cmd>q<cr>")
```

得到 `Space t n` 下一标签、`Space t p` 上一标签、`Space q` 退出、`Space h`
聚焦左栏、`Space l` 聚焦主区；`gt`/`gT` 保留。`Space` 单独播放/暂停只在没有
更长候选时立即执行，否则等待 `timeoutlen`。

输入状态机：普通模式中一个键开始或扩展待定序列；已是完整绑定且不是更长序列的
前缀时立即执行；是前缀则等待下一键或超时。超时时执行已匹配的较短绑定，否则丢弃。
更长候选不匹配时先执行较短绑定，再把新键当作新序列，不静默丢键。计数保留现有
行为：`1`–`5` 直接切标签；`6`–`9` 或前导 `0` 开始的计数作用于移动、半页、切歌、
音量、进度和行跳转（`{n}gg`/`{n}G`/`{n}gt`）。搜索、命令、确认模式按原样消费
按键；编辑器另外支持 `Ctrl-u`/`Ctrl-w`/`Ctrl-a`/`Ctrl-e`/`Ctrl-k` 和 `Up`/`Down`
历史，Vim 序列不会在文本编辑器内触发。

Help 中的 `VIM KEYMAP` 只读显示：源路径（`~` 缩写）、`timeout N ms`、用户派生
绑定（如 `tab next  space t n`）、`defaults` / `no config found`，以及非零的
warning/ignored 计数。没有设置页、没有键位编辑；重启 TUI 才会重新读取配置。

## 状态与并发

播放生命周期用显式的 `PlaybackFlow` 表示：`Idle`、`LoadingDaily`、
`StartingDaily`、`DailyChain`、`LoadingLikedList`、`LoadingLikedTracks`、
`Shuffle`。每次清空队列、切换来源、进入 setup 都会递增 `flow_ticket`；异步回复
带 ticket，过期回复直接丢弃，不能劫持新播放。

专辑视图使用 generation 关联 `AlbumTracks` 与 `FavoriteAlbum` 回复；跨专辑的旧
回复不会写入当前视图。`BufferState` 是显式状态机，在曲目变化、停止、清空、
开始歌单/专辑时取消。`Probe` 成功前不轮询 `State`；启动探测失败不会被后续状态
轮询覆盖，`refresh` 会重新探测。

所有 async 请求、封面线程和 `mpv` 子进程都有明确的关闭路径。`App` 的 `Drop` 会
等待后端 worker 释放 `NcmApi`/`Mpv`，`Mpv::ensure` 和 IPC 错误路径会回收子进程、
socket 和 reader。`User` 会话探测只在确认未登录（`AuthRequired`、`code=301` 或
`code=200` 且无 `user_id`）时降级匿名；网络类错误保留已有 cookie。

`ncm-api-rs` 提供搜索、日推、喜欢歌曲、歌单、专辑、歌词和播放地址；固定为
`0.1.0`。`song_url` 是当前可用路径，`song_url_v1` 在此环境会返回
`Invalid parameter`，不能作为唯一路径。播放地址按需解析，不预解析整个队列。

后端映射：`cloudsearch` 搜索歌曲/歌单/专辑，`recommend_songs` 取日推，
`likelist` + `song_detail` 取喜欢歌曲，`song_like` 写入爱心，`user_playlist` 取收藏歌单，
`album_sublist`/`album_sub` 取收藏专辑与收藏操作，`playlist_track_all` 取歌单
曲目，`album` 取专辑曲目，`lyric` 取歌词，`song_url` 取播放地址。响应通过共享
的容错归一化器解析，兼容 `name`/`title`/`songName`、`artists`、`albumName`、
`coverImgUrl`/`picUrl`、`duration`、`id`、`visible`、`plLevel` 和
`freeTrailFlag` 等字段。

`mpv` 通过 JSON IPC socket 控制，启动参数为 `--no-video`、`--audio-display=no`、
`--load-scripts=no`、`--force-window=no`，避免用户的 mpv 可视化脚本另开窗口。
`mpv` 缺失时保留 UI，并显示 setup 错误；手工验证可用 `NCM_TUI_MPV_AO=null` 避免
声音。

## 开发

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo build --release
```

项目不写测试，也不写代码内注释；验证使用上述构建检查加手工运行。项目只保留
运行所需的 Rust 源码与 Cargo 文件。

当前边界：不实现音频解码/输出，不做 Web UI、Electron、MPRIS，也不封装官方 KYC/CLI 工具；开发与手工验证不写真实 `$HOME`；非官方接口变化时可能需要调整适配层。

安全边界：本 crate 使用 `#![forbid(unsafe_code)]`，生产代码没有 `unsafe`，也没有把 `unwrap`/`expect` 留在运行路径；依赖树（`std`、`tokio`、`ratatui`、`reqwest` 等）自身可能包含 `unsafe`，那部分不由本 crate 控制。
