# Private .zshenv. The user files must run at top level so their typeset
# declarations and shell options survive startup.
typeset -g __glitty_stage_dir="$ZDOTDIR"
typeset -g __glitty_fixture="${GLITTY_ZSH_FIXTURE-0}"
if (( ${+GLITTY_ORIGINAL_ZDOTDIR} )) && [[ ${GLITTY_ZSH_HAD_ZDOTDIR-1} == 1 ]]; then
    ZDOTDIR=$GLITTY_ORIGINAL_ZDOTDIR
else
    unset ZDOTDIR
fi
unset GLITTY_ORIGINAL_ZDOTDIR GLITTY_ZSH_HAD_ZDOTDIR GLITTY_ZSH_FIXTURE

__glitty_history_guard() {
    if [[ $__glitty_fixture == 1 ]]; then
        HISTFILE=/dev/null
        SAVEHIST=0
    fi
}

# Keep changes made by the preceding user file, including unset and the
# export attribute. Never export the temporary directory to another shell.
__glitty_stage_next() {
    builtin emulate -L zsh
    __glitty_history_guard
    typeset -g __glitty_was_set=${+ZDOTDIR}
    typeset -g __glitty_user_dir="${ZDOTDIR-}"
    typeset -g __glitty_user_type=
    if (( __glitty_was_set )); then
        __glitty_user_type=${(t)ZDOTDIR}
    fi
    unset ZDOTDIR
    typeset -g ZDOTDIR="$__glitty_stage_dir"
}

__glitty_user_file() {
    builtin emulate -L zsh
    if [[ $1 != .zshenv ]]; then
        unset ZDOTDIR
        if (( __glitty_was_set )); then
            typeset -g ZDOTDIR="$__glitty_user_dir"
            if [[ $__glitty_user_type == *export* ]]; then
                builtin export ZDOTDIR
            fi
        fi
    fi
    __glitty_history_guard
    typeset -g __glitty_file="${ZDOTDIR-${HOME-}}/$1"
    [[ -f $__glitty_file && -r $__glitty_file && ! $__glitty_file -ef "$__glitty_stage_dir/$1" ]]
}

__glitty_finish_startup() {
    builtin emulate -L zsh
    __glitty_history_guard
    unset __glitty_stage_dir __glitty_fixture __glitty_was_set __glitty_user_dir
    unset __glitty_user_type __glitty_file
    unfunction __glitty_stage_next __glitty_user_file __glitty_history_guard
    unfunction __glitty_finish_startup
}

if __glitty_user_file .zshenv; then
    builtin source "$__glitty_file"
fi
if [[ -o rcs && ( -o interactive || -o login ) ]]; then
    __glitty_stage_next
else
    __glitty_finish_startup
fi
