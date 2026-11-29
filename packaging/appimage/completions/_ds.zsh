#compdef ds
# zsh completion for the deckstack CLI (ds), written from `ds --help`.
# Installed as usr/share/zsh/site-functions/_ds by assemble.sh.

_ds() {
  local -a verbs globals
  verbs=(
    get set bind unbind watch schema describe daemon status stream colors
    emit events plugin token
  )
  globals=(--socket --token-file --data-dir --json --compact --ndjson --help --version)

  if (( CURRENT == 2 )); then
    _describe -t verbs 'ds verb' verbs
    return
  fi

  case "$words[2]" in
    daemon)
      if (( CURRENT == 3 )); then
        _values 'daemon subcommand' start stop status
      else
        _values 'daemon flag' --device --foreground --data-dir --help
      fi
      ;;
    stream)
      if (( CURRENT == 3 )); then
        _values 'stream subcommand' push stats stop
      else
        case "$words[3]" in
          push)  _values 'stream push flag' --file --dir --fps --loop --credits ;;
          stats) _values 'stream stats' --json keys dial key:0 ;;
          stop)  _values 'stream stop' --json keys dial key:0 ;;
        esac
      fi
      ;;
    schema) _values 'schema kind' state ipc stream-frame plugin-manifest binding action-metadata preview ;;
    get)    _values 'get flag' --fields --rev --json --compact ;;
    set)    _values 'set flag' --if-rev --file --json ;;
    bind)   _values 'bind flag' --do --when ;;
    unbind) _values 'unbind flag' --topic ;;
    watch)  _values 'watch flag' --ndjson --from-rev --max-events ;;
    colors) _values 'colors flag' --if-rev ;;
  esac

  if [[ "$words[CURRENT]" == -* ]]; then
    _values 'global flag' $globals
  fi
}

_ds "$@"
