" nnoremap badA j
let mapleader = " " " leader applies to subsequent mappings
let g:maplocalleader = 'xy'
set number timeoutlen=400
nnoremap <silent> <script> <nowait> <unique> <Leader>tn :tabn<CR>
nmap <Leader>tp :tabp<CR>
noremap <LocalLeader>h :wincmd h<CR>
map <Leader>q :q<CR> | " nnoremap badB j
nnoremap <Leader>l
  \ :wincmd l<CR>
nnoremap <Leader>q :write<CR>
nnoremap <silent> <expr> badC j
nnoremap <buffer> badD k
nnoremap badE :call Something()<CR>
nnoremap badF <Plug>(plugin)
nnoremap <Bogus> j
vnoremap badG j
map! badH k
let sample = "nnoremap badI j | nnoremap badJ j"
nnoremap badK :echo "not an inline comment"<CR>
function! Example()
  nnoremap badL j
endfunction
let sample =<< trim END
  nnoremap badM j
END
source not-read.vim
