# ncm-tui

网易云音乐终端客户端。左侧导航、中间 Now/列表、右侧专辑封面；键盘按 Vim 习惯
组织。登录与元数据由 [`ncm-api-rs`](https://github.com/SPlayer-Dev/ncm-api-rs)
提供，播放交给本机 `mpv`。单个 Rust 二进制，依赖 `mpv` 和网络，不需要 Node.js
或官方开放平台 API key。

## 特性

- 搜索、每日推荐、喜欢的音乐、收藏歌单/专辑、歌词和队列管理。
- 扫码登录、CNMPlayer 会话导入、`NCM_COOKIE` 环境变量。
- 三栏 TUI、`ZEN` 全屏模式、可复用的 `TRACK INFO` 弹层。
- Kitty/Sixel/iTerm2/半块字符封面，共享 LRU 缓存与队列预取。
- 队列、播放位置、音量和来源持久化，默认以暂停状态恢复。
- `y` / `Y` 经 OSC 52 复制歌曲信息到系统剪贴板，SSH 会话同样可用。
- MPRIS 支持桌面媒体键、媒体控件和 `playerctl`，TUI 与用户会话中的无头模式均可使用。
- 无头 daemon 与 `ctl` JSON 控制，适合状态栏、脚本和 cron。
- 读取 Vim/Neovim 普通模式映射作为按键覆盖；不生成项目自己的键位配置。

## 快速开始

依赖：Rust/Cargo（edition 2024）、`mpv`、支持真彩色的终端，以及访问网易云音乐的网络。

```sh
cargo build --release
./target/release/ncm-tui --login
./target/release/ncm-tui
```

### Nix / NixOS

仓库自带 `flake.nix`，提供包、开发环境和 NixOS 模块：

```sh
nix run .#              # 直接运行
nix build .#            # 生成 result/bin/ncm-tui
nix develop             # Rust + cargo + mpv 开发环境
```

在 NixOS 中作为 headless daemon 运行：

```nix
{
  inputs.ncm-tui.url = "git+https://git.k174.dev/k/ncm-tui";
  inputs.ncm-tui.inputs.nixpkgs.follows = "nixpkgs";

  outputs = { self, nixpkgs, ncm-tui }: {
    nixosConfigurations.host = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        ncm-tui.nixosModules.default
        {
          services.ncm-tui = {
            enable = true;
            # cookieFile = config.sops.secrets.ncm-tui.path;
            # extraArgs = [ "--no-resume" ];
          };
        }
      ];
    };
  };
}
```

默认创建 `ncm-tui` 系统用户，状态在 `/var/lib/ncm-tui`，socket 在
`/run/ncm-tui/ncm-tui.sock`。`cookieFile` 会通过 systemd credential 传入
`NCM_COOKIE_FILE`，不会复制到 Nix store；没有设置时，先以服务用户执行
`ncm-tui --login`，或通过 `environment` 之外的安全方式提供 cookie。headless
进程默认使用 `mpv` 的音频输出；没有音频设备时可设置 `NCM_TUI_MPV_AO=null`。
`ctl` 需要访问 0600 的 socket，可用 `sudo -u ncm-tui ncm-tui ctl status`。

`--login` 输出二维码。扫码成功后，会话 cookie 写入
`$XDG_STATE_HOME/ncm-tui/cookie`（默认 `~/.local/state/ncm-tui/cookie`），权限为
`0600`。TUI 不索取 API key，也不运行交互式凭据向导。

已有 CNMPlayer 会话时可以显式导入：

```sh
./target/release/ncm-tui --import-session ~/.config/cnmplayer/auth/session.toml
```

导入器接受 CNMPlayer 的 `cookie = "..."` TOML 行或纯 cookie 文件，要求包含
`MUSIC_U`，只把会话 cookie 写入同一个 `0600` 状态文件。启动时不会读取 CNMPlayer
配置。

没有登录时仍以匿名设备启动：搜索、日推、歌词、专辑/歌单读取和播放地址可用；
喜欢歌曲、收藏歌单、收藏专辑和账号相关日推需要扫码登录。也可以用
`NCM_COOKIE` 直接提供 cookie 字符串，不写入状态文件。

常用启动参数：

| 参数                      | 作用                   |
| ------------------------- | ---------------------- |
| `--login`                 | 扫码登录并保存会话     |
| `--import-session <path>` | 导入 CNMPlayer 会话    |
| `--no-resume`             | 忽略上次保存的播放队列 |
| `--no-mpris`              | 关闭 MPRIS 桌面媒体控制 |
| `--headless` / `--daemon` | 启动无头 daemon        |

## 键位

| 键                                                      | 动作                                                          |
| ------------------------------------------------------- | ------------------------------------------------------------- |
| `gt` / `gT`、`{n}gt`、`Tab` / `Shift+Tab`、`1`–`5`、`?` | 循环/直达标签、打开帮助                                       |
| `h` / `l`、`j` / `k`、`Enter`                           | 聚焦左栏/主区、移动选择、打开或播放                           |
| `gg` / `G`、`{n}gg` / `{n}G`、`Ctrl+u` / `Ctrl+d`       | 首行/末行或第 n 行、半页上/下                                 |
| `/`、`n` / `N`、`g.`                                    | 跳转当前中间内容、重复上/下一次匹配、跳到当前播放行           |
| `:`、`Esc`、`Ctrl+c`                                    | 命令行、取消/返回、任意模式下退出                             |
| `Space`、`[` / `]`、`+` / `-`、方向键、`{n}`            | 播放/暂停、切歌、音量、±5 秒                                  |
| `z`（`i` / `a` 兼容）                                   | 进入 `ZEN` 沉浸模式；`z` / `Esc` 退出                         |
| `h` / `l`、`j` / `k`、`H` / `L`、`Tab`（`ZEN`）         | 上一首/下一首、音量、±5 秒、封面/歌词面                       |
| `Ctrl+a`、`D`、`J` / `K`                                | 追加选中歌曲或整个专辑/歌单、队列删行、队列上/下移            |
| `x`、`y` / `Enter`、`n` / `Esc`                         | 请求清空队列、确认或取消                                      |
| `d`、`u`                                                | 在歌单页刷新日推、收藏                                        |
| `A`、`gA`、`v`、`f`、`F`、`Esc`                         | 打开专辑、当前专辑、详情、爱心、收藏专辑、返回                |
| `y`、`Y`                                                | 复制歌曲信息、复制含专辑与链接的完整信息                      |
| `r`、`?`、`q`                                           | 刷新、帮助、退出（Help 页内 `q` 先返回上一页，`Ctrl+c` 退出） |

`g` 是命名空间前缀：`gg` 跳首行、`gt`/`gT` 切标签、`g.` 跳到当前播放行、
`gA` 跳到当前播放歌曲的专辑；单独按 `g` 超时后不做任何事。`{count}` 计数以
`6`–`9` 或前导 `0` 开头，例如 `03j` 下移三行、`03gt` 切到第 3 个标签、
`02G` 跳到第 2 行。底栏在模式标记后显示尚未完成的计数/前缀；此时按 `Esc`
只清空输入缓冲，不会关闭专辑视图或设置面板。

`ZEN` 是唯一沉浸控制模式：隐藏导航栏、列表和右侧栏，展示大封面、标题与爱心、
垂直居中滚动歌词、进度和音量。按 `Tab` 在歌词分栏面与居中封面面之间切换；
`h`/`Left`/`[`、`l`/`Right`/`]` 切歌，`j`/`Down`/`-`、`k`/`Up`/`+` 调音量，
`H`/`L` 快退/快进，`Space` 播放/暂停，`f` 切换爱心，`v` 打开详情弹层，
`y` 复制歌曲信息，`?` 打开帮助页；退出后恢复进入前的页面和选中项。

`/` 是当前中间栏的跳转工具：在队列、收藏歌单、收藏专辑中按标题/详情定位并移动
选择；在 Now 页搜索歌词并跳转到对应时间。成功跳转后 `n`/`N` 在同一列表或歌词中
循环查找下一个/上一个匹配。歌曲搜索走左侧导航的 Search 页（`2`）。

`A` 打开光标选中歌曲的专辑（Now 页或没有选中歌曲时回退到当前播放歌曲），`gA`
（或 `:album current`）打开当前播放歌曲的专辑。`F` 收藏打开的专辑，`Esc` 回到
收藏专辑。播放状态缺少专辑 ID 时，后端先通过 cloudsearch 专辑查询解析，再请求
专辑曲目。

`f` 切换光标选中歌曲的爱心；已知喜欢集合时会乐观更新列表行、弹层与头部爱心，
写入失败时自动回滚。已喜欢为红色 `♥`，未喜欢在头部/弹层显示 `♡`（列表行只显示
红色 `♥` 以减少视觉噪声）。按 `v` 打开 `TRACK INFO`：显示封面、完整信息、来源、
喜欢状态和当前播放音质；`Esc` 或 `v` 关闭。

`y` 把歌曲的 `歌曲 - 歌手` 复制到系统剪贴板，`Y` 复制包含专辑和
`https://music.163.com/#/song?id=…` 链接的完整信息。复制对象依次取详情弹层、
光标选中歌曲、正在播放歌曲；写入使用终端 OSC 52，需要终端或复用器支持
（Kitty、Ghostty、WezTerm、iTerm2、开箱即用的 tmux 等），SSH 会话复制到本地剪贴板。

在队列页用 `D` 删除选中行，`J`/`K` 上/下移；删除正在播放的歌曲会自动接着播放
下一首。`Ctrl+a` 在歌曲行追加单曲，在收藏歌单/搜索歌单/收藏专辑行追加整个集合。

命令行支持：

```text
:q :quit :qa           退出
:tab <1-6>             切换标签
:play :pause           播放/暂停
:next [n] :prev [n]    切歌
:vol <0-100> | +5/-5   音量
:seek <秒> | +10/-10   跳转进度
:search <查询>         搜索歌曲
:playlist <查询>       搜索歌单
:daily :liked          日推 / 喜欢的音乐
:library :albums       收藏页面
:album [current]       打开专辑
:add :clear :like :fav 队列/收藏操作
:now :queue :lists     切换页面
:help :back :zen       帮助 / 返回 / Zen
:login :setup :refresh 登录 / 设置检查 / 刷新
```

命令行和搜索框支持 `Ctrl-u`、`Ctrl-w`、`Ctrl-a`、`Ctrl-e`、`Ctrl-k`，
`Up`/`Down` 翻阅本次会话历史，`:` 模式下 `Tab` 补全命令名。`Ctrl+c` 在任何模式
都直接退出。

## 桌面媒体键（MPRIS）

TUI 与用户会话中的 `--headless` 默认在 session bus 注册
`org.mpris.MediaPlayer2.ncm_tui`：

```sh
playerctl -l
playerctl -p ncm_tui play-pause
```

GNOME/KDE 的媒体控件可自动识别 MPRIS 播放器。Hyprland 默认不处理 MPRIS，
需要把媒体键显式绑到 playerctl，例如：

```ini
bindl = , XF86AudioPlay, exec, playerctl -p ncm_tui play-pause
bindl = , XF86AudioNext, exec, playerctl -p ncm_tui next
bindl = , XF86AudioPrev, exec, playerctl -p ncm_tui previous
```

同时运行多个播放器时，`-p ncm_tui` 可固定目标；也可以先启动
`playerctld daemon`，再用裸 `playerctl` 跟随最近活动的播放器。裸 `playerctl`
未启动 playerctld 时默认选择第一个可用播放器（常是浏览器）。

MPRIS `Volume` 调整的是 ncm-tui 的播放器音量（`0.0`–`1.0`），系统音量独立；
`Stop` 沿用暂停行为，保留当前歌曲和播放位置。`Position` 约每 0.5 秒刷新一次。
MPRIS 仅在当前 session bus 上可见：没有 session bus 时（例如 NixOS 系统级
daemon），仍可使用 TUI 或 `ctl`。同一 bus 上启动多个启用 MPRIS 的 ncm-tui
实例时，后启动的实例接管名称，先前实例不会自动收回；建议只让一个实例注册，
其他实例使用 `--no-mpris`。headless 模式不暴露 `Quit`，避免媒体控件误停
daemon；用 `ctl quit` 或 SIGTERM 停止。`--no-mpris` 可为单个实例关闭注册。

## 播放与会话

每个本地日历日第一次启动时，如果没有可恢复的上次会话队列，则按顺序播放日推：
重建队列，从第一首开始。最后一首日推结束后，切换到“喜欢的音乐”歌单并随机播放。
当天标记位于 `$XDG_STATE_HOME/ncm-tui/last-daily`，属于运行状态，不是用户配置。

| 来源       | 模式                         |
| ---------- | ---------------------------- |
| 日推       | 顺序，结束后随机播放喜欢歌单 |
| 喜欢的音乐 | 随机                         |
| 收藏歌单   | 顺序                         |
| 收藏专辑   | 顺序                         |

顺序来源使用后端队列顺序。喜欢歌单由 TUI 在本地打乱：拉取曲目、清空队列、播放
一首随机曲，当前曲结束后再随机选下一首；手动选择其他歌曲或开始其他来源会取消
本次随机会话。日推到喜欢歌单的接力只观察日推最后一首，提前结束某一首日推不触发；
日推过程中手动切歌会取消接力。

网络卡顿时，若后端报告正在播放但进度连续五秒不前进，或 `state` 请求超时，TUI
发送暂停并显示 `buffering`，四秒后用 `resume` 探测；进度恢复后清除缓冲状态。
手动播放/暂停、切歌、定位或开始其他歌曲都会取消自动缓冲状态。

退出时会将当前队列、曲目序号、播放进度、音量与歌单来源原子写入
`$XDG_STATE_HOME/ncm-tui/session.json`，不保存 cookie 或音频直链。下次启动时若
存在有效会话，默认以暂停状态恢复（提示 `Resumed last session · Space to play`），
按 `Space` 继续播放；`--no-resume` 可跳过恢复。

## 状态与音质

| 数据            | 默认路径                               | 说明                       |
| --------------- | -------------------------------------- | -------------------------- |
| cookie          | `$XDG_STATE_HOME/ncm-tui/cookie`       | 登录会话，权限 `0600`      |
| session         | `$XDG_STATE_HOME/ncm-tui/session.json` | 队列、位置、音量与来源     |
| daily 标记      | `$XDG_STATE_HOME/ncm-tui/last-daily`   | 当天日推是否已启动         |
| headless socket | `$XDG_RUNTIME_DIR/ncm-tui.sock`        | 可用 `NCM_TUI_SOCKET` 覆盖 |

`XDG_STATE_HOME` 未设置时默认 `~/.local/state`；socket 没有 runtime 目录时退回
state 目录。音频不落盘，没有下载缓存；播放地址按需解析，不保存到 session。
封面缓存只在内存中，容量 64，队列变化和切歌时预取当前与后续 2–3 首。

播放地址优先请求 `/api/song/enhance/player/url/v1`，按
`jymaster → hires → lossless → exhigh → higher → standard` 从高到低协商；以服务端
返回的实际 `level`、`br`、`size` 和 `freeTrialInfo` 为准。高等级返回空 URL 或试听
时继续降级；全部候选都只有试听时才使用试听，并在 Track Info 标记 `trial`。
v1 不可用时回退到 legacy 播放地址接口。请求档位与实际档位分别记录，避免把请求的
Master 当成实际返回的音质。

可用环境变量：

```text
NCM_COOKIE                    直接提供 cookie，不写状态文件
NCM_COOKIE_FILE               从指定文件读取 cookie（适合 systemd credentials）
NCM_TUI_SOCKET                headless socket 路径
NCM_TUI_IMAGE_PROTOCOL        强制 halfblocks 等图像协议
NCM_TUI_MPV_AO                设为 null 时禁用声音输出
NCM_TUI_MPV                   指定 mpv 可执行文件
NCM_TUI_NO_VIM_RUNTIME=1      跳过 Vim/Neovim 运行时键位查询
```

## 无头模式

不启动 TUI，启动一个独立的后端、队列和 mpv 进程，通过本地 Unix socket 接受 CLI
控制。它不能接管正在运行的 TUI；两者是独立实例。适合状态栏、热键脚本、cron 或
远程 SSH 会话。headless 不会自动开始日推，需要显式执行 `ctl daily`。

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

`ctl` 每次连接只发送一条命令，并输出一行 JSON；失败时输出
`{"ok":false,"error":"..."}` 并返回非 0。常用命令：

| 命令                                           | 作用                                   |
| ---------------------------------------------- | -------------------------------------- |
| `status` / `list`                              | 当前播放状态、队列位置、页面行         |
| `play` / `pause` / `toggle`                    | 播放、暂停、切换                       |
| `next` / `prev`                                | 下一首、上一首                         |
| `volume <0-100>` / `seek <秒>`                 | 音量、进度                             |
| `like` / `favorite`                            | 当前歌曲爱心、当前专辑收藏             |
| `add` / `remove [序号]` / `clear`              | 添加、删除或清空队列                   |
| `move <from> <to>` / `queue-up` / `queue-down` | 移动队列项                             |
| `search <查询>` / `playlist <查询>`            | 搜索歌曲或歌单                         |
| `daily` / `liked` / `album [current]`          | 日推、喜欢歌单、打开专辑               |
| `queue` / `playlists` / `albums` / `now`       | 切换并列出页面                         |
| `tab <1-6>` / `select <序号>` / `current`      | 切页、选择行、跳到当前播放行           |
| `open` / `enter` / `back`                      | 播放选中项、打开歌单或专辑、关闭专辑页 |
| `up` / `down` / `first` / `last`               | 移动选择                               |
| `next-match` / `prev-match`                    | 重复上一次搜索跳转                     |
| `quit`                                         | 停止 daemon 并清理 socket              |

搜索后播放第一首：

```sh
ncm-tui ctl search "artist title"
ncm-tui ctl select 0
ncm-tui ctl open
```

socket 默认位于 `$XDG_RUNTIME_DIR/ncm-tui.sock`；没有 runtime 目录时退回
`$XDG_STATE_HOME/ncm-tui/ncm-tui.sock`。socket 和新建的直接父目录权限分别为
`0600`/`0700`，只监听本机 Unix socket，不开放网络端口。`ctl` 不会自动启动
daemon；同一 socket 只允许一个 daemon。cron 等没有 `XDG_RUNTIME_DIR` 的环境应
显式设置它，并与 daemon 保持一致。

## 界面

- 左侧固定 13 列导航：距窗口 2 列，距主区 2 列；中栏从导航右侧向左扩展，右侧
  封面区自适应，100/120/140 列时封面约为 21/26/31 列。
- 中间为 `NOW PLAYING`、标题、歌手 · 专辑、进度线与居中滚动歌词；搜索、队列、
  列表和帮助替换下半区，顶部保留当前歌曲上下文。
- 86–99 列只保留 `ALBUM` 封面；85 列以下不显示右栏，Now 页使用行内封面；
  80 列以下改为单列和水平标签。
- 底栏固定列宽：模式胶囊、待处理槽、播放状态、队列位置、已播/总时长、音量、
  `? help`。异步状态只在预留槽内变化，不推动整行。
- `NORMAL` 为中性灰；`ZEN` 使用浅灰胶囊并显示控制提示。播放中的歌曲前显示
  `>`，已喜欢歌曲在时长前独立 2 列槽位显示红色 `♥`。
- 封面优先使用终端图像协议；无协议或请求失败时退回真彩色半块字符，缺失时使用
  基于标题/歌单名哈希的过程化封面。
- 配色：背景 `#060606`、正文 `#ededed`、弱化 `#7d7d7d`、细线 `#2a2a2a`、强调
  `#ff3e3e`、暗强调 `#8f2b2b`。只使用终端等宽字体，用粗细和细线区分层级。

## Vim/Neovim 键位桥

启动时从当前环境发现配置，不假设固定的 `nvim` 路径：`$HOME/.vimrc`、
`$HOME/.vim/vimrc`、`$MYVIMRC`、`$XDG_CONFIG_HOME/vim/vimrc`，以及
`$XDG_CONFIG_HOME/${NVIM_APPNAME:-nvim}/init.vim` 或 `init.lua`。存在 Neovim
配置时，它是唯一来源，`.vimrc` 被忽略；Neovim 内 `init.lua` 优先。

静态读取后，当选中编辑器的配置文件存在且可执行文件在 `PATH` 中时，只执行一次
运行时查询（Vim: `maplist()`，Neovim: `nvim_get_keymap("n")`），超时 3 秒，失败
回退静态解析。该查询会执行用户的编辑器配置，副作用与正常启动编辑器相同；设置
`NCM_TUI_NO_VIM_RUNTIME=1` 可跳过。Help 的 `VIM KEYMAP` 显示源路径、`timeout`、
派生绑定和 warning/ignored 计数。完整语法、支持范围和合并规则见
[键位桥细节](docs/vim-keymap.md)。

## 开发

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo build --release
```

项目不写测试，也不写代码内注释；验证使用上述构建检查加手工运行。生产代码使用
`#![forbid(unsafe_code)]`，运行路径不保留 `unwrap`/`expect`；依赖树自身可能包含
`unsafe`，不由本 crate 控制。

## 边界

- 网易云接口属于非官方接口，可能随时变化；仅用于个人、合法的访问，并使用账号
  权限内的功能。
- 音频解码与输出交给 `mpv`；交互入口为 TUI、`ctl` 和 MPRIS。
- TUI 和 headless 是独立实例；`ctl` 不接管正在运行的 TUI。
- 开发与手工验证使用隔离的 `XDG_STATE_HOME`、`XDG_RUNTIME_DIR` 和
  `NCM_TUI_SOCKET`，不写真实用户状态目录。

## 许可证

GPL-3.0-only，完整文本见 [LICENSE](LICENSE)。
