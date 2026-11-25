-- vim.keymap.set('n', 'badA', 'j')
--[=[
vim.keymap.set('n', 'badB', 'j')
]=]
local sample = [==[
vim.keymap.set('n', 'badC', 'j')
]==]
local quoted = "vim.keymap.set(\"n\", \"badD\", \"j\")"
require('not_read')
local map = vim.keymap.set
local km = vim.api.nvim_set_keymap
vim.g.mapleader = ' '
vim.g.maplocalleader = [[ab]]
vim.opt.timeoutlen = 25
vim.o.timeoutlen = 200
map({ 'x', 'normal' }, '<Leader>q', [=[<cmd>quit<cr>]=], {
  desc = "Quote: \"Quit\", plus ), } and end", meta = { 'buffer', true },
})
map('n', '<C-d>', '<C-d>zz')
map('n', '<C-u>', '<C-u>zz')
map('n', '\"', 'j')
km('n', '<LocalLeader>l', '<cmd>wincmd l<cr>', { expr = false })
vim.keymap.set('n', '<Leader>tn', ':tabnext 4<CR>')
vim.api.nvim_set_keymap('n', 'zz', 'gT', {})
map('n', '<Leader>q', '<cmd>buffers<cr>')
map('!', 'badE', 'j')
map({ 'x', 'v' }, 'badF', 'k')
map('n', 'badG', 'j', { buffer = true })
map('n', 'badH', 'j', { ['expr'] = true })
map('n', 'badI', 'j', options)
map('n', 'badJ', function()
  if something then
    vim.keymap.set('n', 'badK', 'j')
  end
  return (function(_, _) return 'x', 'y' end)(1, 2)
end, { desc = 'an actual callback' })
map('n', 'badL', 'g' .. 't')
local setup = function()
  vim.keymap.set('n', 'badM', 'j')
end
map = user_function
map('n', 'badN', 'j')
