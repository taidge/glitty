# Private .zshrc. Only inspect prompt state, never the arguments of preexec.
__glitty_restore_prompt() {
    if [[ -n ${__glitty_wrapped-} && ${PS1-} == "${__glitty_wrapped-}" ]]; then
        PS1=$__glitty_original
    fi
}

__glitty_start_command() {
    builtin emulate -L zsh
    __glitty_restore_prompt
    __glitty_running=1
    builtin printf '\033]633;C\007' >&2
    return 0
}

__glitty_finish_command() {
    local code=$?
    builtin emulate -L zsh
    if (( __glitty_running )); then
        __glitty_running=0
        builtin printf '\033]633;D;%d\007' "$code" >&2
    fi
    __glitty_restore_prompt
    return 0
}

__glitty_draw_prompt() {
    local begin=$'\033]633;A\007' end=$'\033]633;B\007'
    # Keep the markers invisible to ZLE's width calculations. If the user
    # disabled prompt escapes, don't print literal percent tokens instead.
    if [[ -o promptpercent ]]; then
        begin="%{$begin%}"
        end="%{$end%}"
    fi
    builtin emulate -L zsh
    local dir="$PWD" bs='\' semicolon='\x3b' space='\x20'
    if [[ ${#dir} -gt 4096 || $dir == *[[:cntrl:]]* ]]; then
        dir=
    else
        dir=${dir//"$bs"/"$bs$bs"}
        dir=${dir//';'/"$semicolon"}
        dir=${dir//' '/"$space"}
    fi
    builtin printf '\033]633;P;Cwd=%s\007' "$dir" >&2
    typeset -g __glitty_original="${PS1-}"
    typeset -g __glitty_wrapped="$begin$__glitty_original$end"
    PS1=$__glitty_wrapped
    return 0
}

__glitty_install_prompt() {
    builtin emulate -L zsh
    # Leave existing shell integration and unrelated title OSCs alone.
    case ${PS1-} in
        *']633;A'*|*']133;A'*) return 0 ;;
    esac
    if (( ! ${+preexec_functions} )); then
        typeset -ga preexec_functions=()
    fi
    if (( ! ${+precmd_functions} )); then
        typeset -ga precmd_functions=()
    fi
    if (( ${precmd_functions[(I)__glitty_draw_prompt]} )); then
        return 0
    fi
    typeset -g __glitty_running=0
    preexec_functions=(__glitty_start_command "${preexec_functions[@]}")
    precmd_functions=(__glitty_finish_command "${precmd_functions[@]}" __glitty_draw_prompt)
}

if __glitty_user_file .zshrc; then
    builtin source "$__glitty_file"
fi
if [[ -o rcs && -o login ]]; then
    __glitty_stage_next
else
    __glitty_finish_startup
    if [[ -o rcs ]]; then
        __glitty_install_prompt
    fi
fi
