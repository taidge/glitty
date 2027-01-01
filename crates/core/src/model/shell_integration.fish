# Sourced by --init-command after the user's interactive configuration.
status is-interactive; or return 0
functions --query __glitty_fish_before_prompt; and return 0

# A bare Fish configuration may paint suggestions as ordinary input. Make
# the suffix identifiable in the PTY grid without overriding a theme or
# writing universal variables to the user's configuration.
set --query fish_color_autosuggestion; or set --global fish_color_autosuggestion brblack

function __glitty_fish_wrap_prompt
    # Asking Fish for the definition also loads an autoloaded fish_prompt.
    # A theme may install a different function after the shell has started.
    if functions fish_prompt | string match --quiet '*__glitty_fish_user_prompt*'
        return
    end
    functions --erase __glitty_fish_user_prompt
    if functions --query fish_prompt
        functions --copy fish_prompt __glitty_fish_user_prompt; or return
    else
        # Without the optional shared functions, Fish draws its built-in
        # fallback directly. There is no function for us to copy.
        function __glitty_fish_user_prompt
            builtin printf '%s@%s %s > ' "$USER" "$hostname" "$PWD"
        end
    end
    function fish_prompt
        # The user's prompt must run first so it sees the previous command's
        # status. Keep internal line breaks, just as the reader normally does.
        set -l rendered (__glitty_fish_user_prompt | string collect)
        builtin printf '%s\e]633;B\a' "$rendered"
    end
end

function __glitty_fish_before_prompt --on-event fish_prompt
    set -l previous $status
    __glitty_fish_wrap_prompt
    # An invalid directory explicitly clears any earlier location. Check
    # before command substitution, which would strip trailing newlines.
    set -l cwd ''
    if not string match --quiet --regex '[\x00-\x1f\x7f-\x9f]' -- "$PWD"
        if test (string length -- "$PWD") -le 4096
            set cwd (string replace --all -- '\\' '\\\\' "$PWD")
            set cwd (string replace --all -- ';' '\x3b' "$cwd")
            set cwd (string replace --all -- ' ' '\x20' "$cwd")
        end
    end
    # Emit A before Fish draws either part of the left prompt. Leave the
    # mode prompt and right prompt alone, including their independent repaints.
    builtin printf '\e]633;P;Cwd=%s\a\e]633;A\a' "$cwd"
    return $previous
end

function __glitty_fish_preexec --on-event fish_preexec
    builtin printf '\e]633;C\a'
end

function __glitty_fish_postexec --on-event fish_postexec
    builtin printf '\e]633;D;%d\a' $status
end

__glitty_fish_wrap_prompt
