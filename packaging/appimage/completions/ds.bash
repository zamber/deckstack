# bash completion for the deckstack CLI (ds), written from `ds --help`.
# Installed as usr/share/bash-completion/completions/ds by assemble.sh.
_ds() {
  local cur prev
  COMPREPLY=()
  cur="${COMP_WORDS[COMP_CWORD]}"
  prev="${COMP_WORDS[COMP_CWORD-1]}"

  local verbs="get set bind unbind watch schema describe daemon status stream colors emit events plugin token"
  local globals="--socket --token-file --data-dir --json --compact --ndjson --help --version"

  if [ "$COMP_CWORD" -eq 1 ]; then
    COMPREPLY=($(compgen -W "$verbs" -- "$cur"))
    return 0
  fi

  case "$prev" in
    --socket|--token-file|--data-dir|--file)
      COMPREPLY=($(compgen -f -- "$cur"))
      return 0
      ;;
  esac

  case "${COMP_WORDS[1]}" in
    daemon)
      if [ "$COMP_CWORD" -eq 2 ]; then
        COMPREPLY=($(compgen -W "start stop status" -- "$cur"))
      else
        COMPREPLY=($(compgen -W "--device --foreground --data-dir --help" -- "$cur"))
      fi
      return 0
      ;;
    stream)
      if [ "$COMP_CWORD" -eq 2 ]; then
        COMPREPLY=($(compgen -W "push stats stop" -- "$cur"))
      else
        case "${COMP_WORDS[2]}" in
          push)  COMPREPLY=($(compgen -W "--file --dir --fps --loop --credits" -- "$cur")) ;;
          stats) COMPREPLY=($(compgen -W "--json keys dial key:0" -- "$cur")) ;;
          stop)  COMPREPLY=($(compgen -W "--json keys dial key:0" -- "$cur")) ;;
        esac
      fi
      return 0
      ;;
    schema)  COMPREPLY=($(compgen -W "state ipc stream-frame plugin-manifest binding action-metadata preview" -- "$cur")); return 0 ;;
    get)     COMPREPLY=($(compgen -W "--fields --rev --json --compact" -- "$cur")); return 0 ;;
    set)     COMPREPLY=($(compgen -W "--if-rev --file --json" -- "$cur")); return 0 ;;
    bind)    COMPREPLY=($(compgen -W "--do --when" -- "$cur")); return 0 ;;
    unbind)  COMPREPLY=($(compgen -W "--topic" -- "$cur")); return 0 ;;
    watch)   COMPREPLY=($(compgen -W "--ndjson --from-rev --max-events" -- "$cur")); return 0 ;;
    colors)  COMPREPLY=($(compgen -W "--if-rev" -- "$cur")); return 0 ;;
  esac

  if [[ "$cur" == -* ]]; then
    COMPREPLY=($(compgen -W "$globals" -- "$cur"))
  fi
  return 0
}
complete -F _ds ds
