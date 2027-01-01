# Private .zlogin. Leave the user's own ZDOTDIR in effect for .zlogout.
if __glitty_user_file .zlogin; then
    builtin source "$__glitty_file"
fi
__glitty_finish_startup
if [[ -o interactive && -o rcs ]]; then
    __glitty_install_prompt
fi
