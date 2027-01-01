# Private .zprofile. Zsh itself selects login shells and runs global files.
if __glitty_user_file .zprofile; then
    builtin source "$__glitty_file"
fi
if [[ -o rcs ]]; then
    __glitty_stage_next
else
    __glitty_finish_startup
fi
