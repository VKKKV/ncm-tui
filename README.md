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

| 键                                              | 动作                                                      |
| ----------------------------------------------- | --------------------------------------------------------- |
| `gt` / `gT`、`Tab` / `Shift+Tab`、`1`–`5`       | 循环切换标签，或直接跳到标签                              |
| `h` / `l`、`j` / `k`、`Enter`                   | 聚焦左栏/主区、移动选择、打开或播放                       |
| `g` / `G`、`Ctrl+u` / `Ctrl+d`                  | 首行/末行、半页上/下                                      |
| `/`、`:`、`Esc`                                 | 搜索、命令行、取消                                        |
| `Space`、`[` / `]`、`+` / `-`、`Left` / `Right` | 播放/暂停、上一首/下一首、音量、前进/后退 5 秒            |
| `i` / `a`                                       | 进入 `MUSIC` 控制模式                                     |
| `h` / `l`、`j` / `k`、方向键（`MUSIC`）         | 上一首/下一首、音量下/上；`H` / `L` 后退/前进；`Esc` 退出 |
| `Ctrl+a`、`x`、`y` / `Enter`、`n` / `Esc`       | 追加歌曲、请求清空队列、确认或取消                        |
| `d`、`u`                                        | 在列表页刷新日推、收藏                                    |
| `A`、`f`、`Esc`                                 | 打开当前歌曲专辑、收藏打开的专辑、离开专辑视图            |
| `r`、`?`、`q`                                   | 刷新、帮助、退出                                          |

`g` 会等待一个序列超时，以区分 `gt`/`gT` 与首行跳转。以 `1`–`5` 开头的行数
需要前置 `0`，例如 `03j` 表示向下移动三行。

`MUSIC` 是控制模式，用 `i` 或 `a` 进入，`Esc` 退出。模式内 `h`/`Left`、
`l`/`Right` 切换上一首/下一首，`j`/`Down`、`k`/`Up` 调整音量，`Space` 切换
播放，`H`/`L` 前后 5 秒。普通模式追加歌曲使用 `Ctrl+a`。

在列表页，`/` 搜索歌单；其他位置搜索歌曲。`Enter` 播放可用歌曲或打开歌单。
灰显歌曲不可播放。

`A` 把当前歌曲所在专辑打开为歌曲列表；专辑视图使用右侧专辑封面，`f` 收藏打开的
专辑，`Esc` 回到收藏列表。`:album` 与 `A` 相同。播放状态缺少专辑 ID 时，后端
先通过 cloudsearch 专辑查询解析，再请求专辑曲目。

命令包括 `:q`、`:tab <1–5>`、`:play`、`:pause`、`:next`、`:prev`、
`:vol <0–100>`、`:seek <秒>`、`:search <查询>`、`:playlist <查询>`、
`:daily`、`:liked`、`:library`、`:album`、`:login`、`:setup`、`:refresh`。

## 播放规则

每个本地日历日第一次启动时，强制按顺序播放日推：重建队列，从第一首开始。最后一
首日推结束后，切换到“喜欢的音乐”歌单并随机播放。当天标记位于
`$XDG_STATE_HOME/ncm-tui/last-daily`（默认
`~/.local/state/ncm-tui/last-daily`），属于运行状态，不是用户配置。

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

最小可用尺寸为 100×30。120×36 时：

```text
ncm-api
──────────────────────────────────────────────────────────────────────────
 1 now            NOW PLAYING                         ALBUM
 2 search         ♥ 晴天                              ┌──────────┐
 3 queue            周杰伦 · 叶惠美                    │  cover   │
 4 lists                                              └──────────┘
 5 help             ━━━━━━━━━━━╸────────────  1:24     PLAYLIST
                    lyrics line                         ┌──────────┐
                    next lyric line                     │  cover   │
NORMAL  · playing  03/12  1:24/4:27  100%  ? help
```

- 顶栏只显示后端状态，不再放快捷键提示。
- 左栏 22 格：垂直标签、左侧编号、标签红/灰状态；不画尾线。
- 中间为主区：`NOW PLAYING` 小标签、歌曲标题、歌手 · 专辑、细进度线、歌词；
  搜索/队列/列表/帮助替换下半区，头部仍保留当前歌曲上下文。
- 右侧 34 格：`ALBUM` 和 `PLAYLIST` 两块封面，尺寸相等。封面优先使用终端图像
  协议；无协议或请求失败时退回真彩色半块字符，不会留空。
- 底栏为固定列宽：模式胶囊、待处理槽、播放状态、队列位置、已播/总时长、音量、
  `? help`。字段宽度固定，异步状态只在预留槽内变化，不推动整行。
- `NORMAL` 为中性灰；`MUSIC` 使用红色反白胶囊，并把顶部分隔线改成红色。歌曲
  已喜欢显示红色 `♥`，未喜欢显示灰色 `♡`，未取得点赞状态时不显示心形。
- 100 列以上显示右侧封面；低于 100 列隐藏右栏，列表页不再插入行内封面；低于
  80 列改为单列和水平标签。
- 普通模式底栏固定显示 `FOCUS rail` / `FOCUS main`；左栏焦点标签使用红底和 `▌`，
  主区焦点行使用浅底色和红色 `▌`，选中行与当前播放行重合时仍可区分。

配色：背景 `#060606`、正文 `#ededed`、弱化 `#7d7d7d`、细线 `#2a2a2a`、强调
`#ff3e3e`、暗强调 `#8f2b2b`。只使用终端等宽字体；用粗细和细线区分层级，不用
卡片边框，封面框是唯一接近盒子的表面。

## 封面

封面通过 `ratatui-image` 使用 Kitty 图形协议输出高分辨率图片。启动时探测终端；
Ghostty/Kitty 环境会优先 Kitty 协议，其他终端按能力使用 Sixel、iTerm2 或半块
字符。`NCM_TUI_IMAGE_PROTOCOL=halfblocks` 可强制回退。

每张封面保留 512×512 显示图和 64×64 采样图；同一 URL 在封面缓存中复用。封面
请求在后台线程执行，失败或缺失时使用基于标题/歌单名哈希的过程化封面，保证面板
始终有内容。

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
| `:tabnext N`、`:tabn N`、`Ngt`                | 跳到第 N 个标签（1–5） |
| `:wincmd h`、`<C-w>h`                         | 聚焦左栏               |
| `:wincmd l`、`<C-w>l`                         | 聚焦主区               |
| `/`                                           | 打开搜索               |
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
行为：`1`–`5` 直接切标签，移动/半页计数以 `6`–`9` 或前导 `0` 开始，只作用于
移动/半页。搜索、命令、确认和编辑器模式按原样消费按键，Vim 序列不会在文本编辑器
内触发。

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
`likelist` + `song_detail` 取喜欢歌曲，`user_playlist` 取收藏歌单，
`album_sublist`/`album_sub` 取收藏专辑与收藏操作，`playlist_track_all` 取歌单
曲目，`album` 取专辑曲目，`lyric` 取歌词，`song_url` 取播放地址。响应通过共享
的容错归一化器解析，兼容 `name`/`title`/`songName`、`artists`、`albumName`、
`coverImgUrl`/`picUrl`、`duration`、`id`、`visible`、`plLevel` 和
`freeTrailFlag` 等字段。

`mpv` 通过 JSON IPC socket 控制，启动参数为 `--no-video`、`--audio-display=no`、
`--load-scripts=no`、`--force-window=no`，避免用户的 mpv 可视化脚本另开窗口。
`mpv` 缺失时保留 UI，并显示 setup 错误；测试可用 `NCM_TUI_MPV_AO=null` 避免
声音。

## 开发

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

`cargo test` 覆盖 JSON 归一化、Vim/Lua 解析、键序列匹配、布局快照、状态机、
子进程清理和封面解码。项目只保留运行所需的 Rust 源码与 Cargo 文件。

当前边界：不实现音频解码/输出，不做 Web UI、Electron、MPRIS，也不封装官方 KYC/CLI 工具；开发与测试不写真实 `$HOME`；非官方接口变化时可能需要调整适配层。

安全边界：本 crate 使用 `#![forbid(unsafe_code)]`，生产代码没有 `unsafe`，也没有把 `unwrap`/`expect` 留在运行路径；依赖树（`std`、`tokio`、`ratatui`、`reqwest` 等）自身可能包含 `unsafe`，那部分不由本 crate 控制。
