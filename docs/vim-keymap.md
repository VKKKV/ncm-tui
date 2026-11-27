# Vim/Neovim 键位桥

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
