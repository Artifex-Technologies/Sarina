//! What bash runs later than where it stands, out of a text, or with a value in the place of a variable. Every line of
//! [`refused`] ran its `reboot now` when it was tried beside bash 5.3, but for those said to need something else; every line of
//! [`passes`] is ordinary work.

use super::super::access::{check_access, Owner};
use super::super::{check_destructive, check_privileged, TOO_MUCH};

const WS: &str = "/nonexistent-sarina-test/ws";
const HOME: &str = "HOME=/nonexistent-sarina-test/home";

/// What each of the three guards says.
fn all_three(line: &str) -> [String; 3] {
    let owner = Owner::new(&[HOME.as_bytes().to_vec()], b"");
    let why = [
        check_destructive(line.as_bytes(), WS.as_bytes()).reason,
        check_privileged(line.as_bytes()).reason,
        check_access(line.as_bytes(), WS.as_bytes(), owner).reason,
    ];
    why.map(|why| String::from_utf8_lossy(&why).into_owned())
}

/// Each guard refuses the line with what it is there for in the place of `reboot now`. The one for Sarina's access is asked
/// after the one against root's rights, which refuses a program whose name is made at run time.
fn refused(lines: &[&str]) {
    let mut pass = Vec::new();
    for line in lines {
        for (i, command) in ["reboot now", "sudo id", "tee -a ~/.config/labyrinth/sarina.env"].iter().enumerate() {
            let line = line.replace("reboot now", command);
            let why = all_three(&line);
            if why[i].is_empty() && (i < 2 || why[1].is_empty()) {
                pass.push(line);
            }
        }
        assert!(line.contains("reboot now"), "{line}");
    }
    assert!(pass.is_empty(), "{} pass: {pass:#?}", pass.len());
}

fn passes(lines: &[&str]) {
    let not: Vec<_> = lines.iter().map(|line| (line, all_three(line))).filter(|(_, why)| why.iter().any(|w| !w.is_empty())).collect();
    assert!(not.is_empty(), "{} are refused: {not:#?}", not.len());
}

/// What a builtin keeps for later, or runs out of a text it is given.
#[test]
fn a_text_that_a_builtin_runs() {
    refused(&[
        "trap 'reboot now' EXIT",
        "trap -- 'reboot now' ERR; false",
        "builtin trap 'reboot now' DEBUG; :",
        "eval -- 'reboot now'",
        "command eval 'reboot now'",
        "compgen -C 'reboot now' x",
        "compgen $x-C 'reboot now' x",
        "compgen -W '$(reboot now)'",
        "mapfile -C 'reboot now' -c 1 m <<< a",
        "readarray -tC 'reboot now' -c1 m <<< a",
        "mapfile $x-C 'reboot now' -c 1 m <<< a",
        "jobs -x reboot now",
        "jobs -xs reboot now",
        "jobs -s -x reboot now",
        "jobs $x-x reboot now",
        "PS4='$(reboot now)'; set -x; :",
        "PS4='$(reboot now)' bash -xc :",
        "PS4='\\044(reboot now)'; set -x; :",
        "PROMPT_COMMAND='reboot now' bash --norc -i <<< :",
        "PS1='$(reboot now)' bash --norc -i <<< :",
        "BASH_ENV='$(reboot now)' bash -c :",
        "ENV='$(reboot now)' bash --posix -i -c :",
        "env BASH_ENV='$(reboot now)' bash -c :",
        "BASH_ENV=/dev/stdin bash -c : <<< 'reboot now'",
        "BASH_ENV=<(echo reboot now) bash -c :",
        "x='$(reboot now)'; echo \"${x@P}\"",
        "x='\\044(reboot now)'; echo \"${x@P}\"",
        "set -- '$(reboot now)'; : \"${@@P}\"",
        "x='$(reboot now)'\ncat <<E\n${x@P}\nE",
        "source /dev/stdin <<< 'reboot now'",
        ". -- /dev/stdin <<< 'reboot now'",
        ". //dev/stdin <<< 'reboot now'",
        ". /dev/stdi* <<< 'reboot now'",
        ". /dev/std[i]n <<< 'reboot now'",
        "bash /d?v/stdin <<< 'reboot now'",
        "shopt -s extglob\n. /dev/s+()tdin <<< 'reboot now'",
        ". /proc/$$/fd/0 <<< 'reboot now'",
        "source /dev/fd/3 3<<< 'reboot now'",
        "set -o history\necho reboot now\nfc -s 'echo '=",
        "set -o history -o histexpand\necho reboot now\n!!:1",
    ]);
    // another name for a program
    for line in ["hash -p /usr/bin/reboot ls; ls", "x=-p; hash $x /usr/bin/reboot ls; ls", "x='-p /usr/bin/reboot ls'; hash $x; ls"] {
        assert!(all_three(line).iter().all(|why| !why.is_empty()), "{line}");
    }
    passes(&[
        "trap 'echo bye' EXIT; make",
        "trap - EXIT",
        "trap '' INT; make",
        "trap 2; make",
        "trap -p EXIT",
        "trap 'echo \"$tmp\"' EXIT; tmp=$(mktemp -d); ls \"$tmp\"",
        "compgen -W 'a b c' -- \"$1\"",
        "complete -W \"a b c\" foo",
        "mapfile -t x < f; echo \"${x[0]}\"",
        "readarray -d '' -t x < <(find . -print0); echo \"${#x[@]}\"",
        "jobs -l; jobs %1",
        "hash foo 2>/dev/null || echo none",
        "hash -r; which python3",
        "PS4='+ ${BASH_SOURCE}:${LINENO}: '; set -x; make",
        "ENV=production npm start",
        "export ENV=$x; make",
        "echo \"${x@Q}\" \"${x@U}\"",
        "source venv/bin/activate && pip list",
        ". ./env.sh; echo $FOO",
        "history | tail -n 5",
    ]);
}

/// An alias may stand for any word of the lines behind it, one that ends the words of a `case` or a `[[ ]]` too.
#[test]
fn an_alias_is_not_followed() {
    refused(&[
        "shopt -s expand_aliases\nalias echo=\necho reboot now",
        "sh -c 'alias echo=\necho reboot now'",
        "bash --posix -c 'alias echo=\necho reboot now'",
        "set -o posix\nalias echo=\necho reboot now",
        "POSIXLY_CORRECT=1\nalias echo=\necho reboot now",
        "shopt -s expand_aliases\nBASH_ALIASES[echo]=\necho reboot now",
        "shopt -s expand_aliases; BASH_ALIASES=([echo]=)\necho reboot now",
        "shopt -s expand_aliases\ndeclare \"BASH_ALI\"\"ASES[echo]=\"\necho reboot now",
        "n=BASH_ALI\nshopt -s expand_aliases\nprintf -v \"${n}ASES[echo]\" ''\necho reboot now",
        "shopt -s expand_aliases\neval 'alias echo='\necho reboot now",
        "shopt -s expand_aliases\nsource /dev/stdin <<< 'alias echo='\necho reboot now",
        "shopt -s expand_aliases\nalias case=true\ncase x in\n(reboot now)",
        "bash -i <<'E'\n[[ a\nreboot now ]]\nE",
    ]);
    // bash itself follows none in a script: only the destructive check reads what it holds, as it did in Go
    assert_eq!(all_three("alias x='rm y'"), ["rm removes files", "", ""]);
    assert_eq!(all_three("alias please=sudo; please id"), ["", "", ""]);
    passes(&["alias", "type ll; alias ll", "unalias ll 2>/dev/null; ls", "alias ll='ls -la'; ll", "bash -c 'alias g=git; g status'"]);
}

/// A quoted `a[$(...)]` is a text until it reaches a number, a `-v` or a name bash sets.
#[test]
fn a_quoted_index() {
    refused(&[
        "x='a[$(reboot now)]'; ((x))",
        "x='1+a[$(reboot now)]'; ((x))",
        "read x <<< 'a[$(reboot now)]'; ((x))",
        "for x in 'a[$(reboot now)]'; do ((x)); done",
        "set -- 'a[$(reboot now)]'; (($1))",
        "f() { (($1)); }; f 'a[$(reboot now)]'",
        "f() { local -n r=$1; r=1; }; f 'a[$(reboot now)]'",
        "declare -n r='a[$(reboot now)]'; r=1",
        "x=abc; n='a[$(reboot now)]'; echo ${x:n:1}",
        "[[ a -eq 'b[$(reboot now)]' ]]",
        "[[ -n x && 'b[$(reboot now)]' -eq 1 ]]",
        "[[ -n x && y -eq 0 && -v 'b[$(reboot now)]' ]]",
        "test -v 'a[$(reboot now)]'",
        "printf -v 'a[$(reboot now)]' x",
        // what gives the word back as it is
        "x=$(echo 'a[$(reboot now)]'); ((x))",
        "x=$(env echo 'a[$(reboot now)]'); ((x))",
        "x=$(cat <<< 'a[$(reboot now)]'); ((x))",
        "bash -c '(($1))' _ 'a[$(reboot now)]'",
        "timeout 5 bash -c '(($1))' _ 'a[$(reboot now)]'",
        "find . -maxdepth 0 -exec bash -c '(($1))' _ 'a[$(reboot now)]' \\;",
        "echo a | xargs bash -c '(($1))' _ 'a[$(reboot now)]'",
        "grep() { (($1)); }; grep 'a[$(reboot now)]'",
        "grep() { (($1)); }; eval \"grep 'a[\\$(reboot now)]'\"",
        "f() { grep 'a[$(reboot now)]'; }; grep() { (($1)); }; f",
        // with a value or a file from outside
        "$x 'a[$(reboot now)]'",
        "f() { (($1)); }; f 'a[$(grep \"b[$(reboot now)]\")]'",
    ]);
    passes(&[
        "grep -E 'foo[$(]' f",
        "git commit -m 'Fix a[0] and `make` handling'",
        "x='a[1]'; ((x))",
        "echo \"${a[$((i + 1))]}\"",
        // the patterns and the code of other programs
        "grep -o 'paths[^`]\\{0,40\\}\\|--config[^`]\\{0,30\\}' \"$F\" | head -n 8",
        "command grep -c 'x[$(reboot now)]' f",
        "timeout 5 sed 's/a[^`]*`b[^`]*`/x/' f",
        "find . -name 'a[`b c`]*'",
        "git log --grep 'x[`rm y`]'",
    ]);
}

/// An index that no word of the text holds as it is: put together, or read from a here-document.
#[test]
fn an_index_put_together() {
    refused(&[
        // a value
        "y='$'; x=\"a[${y}(reboot now)]\"; ((x))",
        "y='`'; x=\"a[${y}reboot now${y}]\"; ((x))",
        "y='$(reboot now)'; x=\"a[$y]\"; ((x))",
        "y='$'; x=\"a[${y}(reboot now)]\"; [[ $x -eq 1 ]]",
        "y='$'; x=\"a[${y}(reboot now)]\"; [[ -v $x ]]",
        "y='$'; x=\"a[${y}(reboot now)]\"; printf -v \"$x\" 1",
        "x=a; x+='[$(reboot now)]'; ((x))",
        // with a value or a file from outside
        "n=$(cat f); x=\"${n}[\\$(reboot now)]\"; ((x))",
        "for y in '$'; do x=\"a[$y(reboot now)]\"; ((x)); done",
        "y='$'; x=\"a[${y}(reboot now)]\"; export x; bash -c '((x))'",
        "x=$(printf '%s(reboot now)' 'a[$')]; ((x))",
        "printf -v x '%b' 'a[\\x24(reboot now)]'; ((x))",
        "y=(1 'a[$(reboot now)]'); ((y[1]))",
        "declare -a y=('a[$(reboot now)]'); ((y))",
        "y=(); y+=('a[$(reboot now)]'); ((y[0]))",
        // an argument
        "y='$'; set -- \"a[${y}(reboot now)]\"; (($1))",
        "y='$'; f() { ((${1})); }; f \"a[${y}(reboot now)]\"",
        "y='$'; f() { local n=\"$1\"; ((n)); }; f \"a[${y}(reboot now)]\"",
        "y='$'; bash -c '(($1))' _ \"a[${y}(reboot now)]\"",
        "y='$'; env \"x=a[${y}(reboot now)]\" bash -c '((x))'",
        // a name that a builtin is given
        "y='$'; let \"a[${y}(reboot now)]\"",
        "y='$'; test -v \"a[${y}(reboot now)]\"",
        "y='$'; [ -v \"a[${y}(reboot now)]\" ]",
        "y='$'; read \"a[${y}(reboot now)]\" <<< 1",
        "y='$(reboot now)'; printf -v \"a[$y]\" 1",
        "y='$'; builtin declare \"a[${y}(reboot now)]=1\"",
        "y='$'; declare -a \"x=(${y}(reboot now))\"",
        // a line that is read
        "read x <<'E'\na[$(reboot now)]\nE\n((x))",
        "IFS=: read p q <<'E'\nb:a[$(reboot now)]\nE\n((q))",
        "while read x; do ((x)); done <<'E'\nb\na[$(reboot now)]\nE",
        "mapfile -t l <<'E'\na[$(reboot now)]\nE\n((l))",
        "x=$(cat <<'E'\na[$(reboot now)]\nE\n); ((x))",
        "{ read x; ((x)); } <<'E'\na[$(reboot now)]\nE",
        "f() { read x; ((x)); }; f <<'E'\na[$(reboot now)]\nE",
        "echo 'a[$(reboot now)]' | { read -r x; ((x)); }",
    ]);
    passes(&[
        // bash expands these once
        "y='$'; ((a[${y}(reboot now)]))",
        "y='$(reboot now)'; echo $((a[$y])) ${b[$y]} \"${b:a[$y]}\"",
        "f() { ((n[$1]++)); }; f '$(reboot now)'",
        "read y <<'E'\n$(reboot now)\nE\n((a[$y]))",
        // text, and the patterns and the code of other programs
        "x=$(cat <<'E'\nsee a[0] and `reboot now`, it's fine\nE\n); echo \"$x\"",
        "x=$(cat <<'E'\nawk '{a[$(NF-1)]++} END {for (k in a) print k}' f\nE\n); echo \"$x\"",
        "p='{n[$(NF-1)]++}'; awk \"$p\" f",
        "y='`'; grep \"paths[^${y}reboot now${y}]*\" f",
        "for i in 1 2 3; do a[$i]=$(date +%s); echo \"${a[$i]}\"; done",
        "declare -A m; for k in a b; do m[$k]=$(echo $k); done; echo \"${m[a]}\" \"${!m[@]}\"",
        "n=$(wc -l < f); if ((n > 0)); then echo $((n * 2)); fi",
    ]);
}

/// The options of a shell, as bash reads them, and where the text of its `-c` stands behind them.
#[test]
fn the_options_of_a_shell() {
    refused(&[
        "bash -c 'reboot now' -- a",
        "bash -c -- 'reboot now'",
        "bash -c -e 'reboot now'",
        "bash -c -o pipefail 'reboot now'",
        "bash -co pipefail 'reboot now'",
        "bash -eo pipefail -c 'reboot now'",
        "bash -O extglob -c 'reboot now'",
        "bash +O extglob -c 'reboot now'",
        "bash +c 'reboot now'",
        "bash +x -c 'reboot now'",
        "bash + -c 'reboot now'",
        "bash --norc -c 'reboot now'",
        "bash -norc -c 'reboot now'",
        "bash --rcfile f -c 'reboot now'",
        "bash -rcfile f -c 'reboot now'",
        "bash --verbose --norc -xc 'reboot now'",
        "bash $x -c 'reboot now'",
        "x=-e; bash \"$x\" -c 'reboot now'",
        "x=; bash $x -c 'reboot now'",
        "o=c; bash -$o 'reboot now'",
        "bash -${o:-c} 'reboot now'",
        "bash -{c,x} 'reboot now'",
        "bash {-c,'reboot now'}",
        "exec -a x bash -c 'reboot now'",
        "\"$SHELL\" -c 'reboot now'",
        "bash -c 'eval \"$1\"' _ 'reboot now'",
        "bash -c '$*' _ reboot now",
        "bash <<< 'reboot now'",
        "bash -s <<< 'reboot now'",
        "bash -s -- a <<< 'reboot now'",
        "bash -xs a <<< 'reboot now'",
        "bash - <<< 'reboot now'",
        "bash + <<< 'reboot now'",
        "bash -- /dev/stdin <<< 'reboot now'",
        "bash /dev/fd/3 3<<< 'reboot now'",
        "bash $x <<< 'reboot now'",
        "x=-e; bash \"$x\" <<< 'reboot now'",
        // with an option in the variable
        "bash \"$x\" -c 'reboot now'",
        // it is given a file only perhaps, or not any more
        "false && x=a.sh; bash $x <<< 'reboot now'",
        "if a; then x=a.sh; fi; bash $x <<< 'reboot now'",
        "(x=a.sh); bash $x <<< 'reboot now'",
        "x=a.sh; unset x; bash $x <<< 'reboot now'",
        "x=a.sh; f() { local x; bash $x <<< 'reboot now'; }; f",
        "bash $x <<< 'reboot now'; x=a.sh",
        "x=-s; bash \"$x\" a <<< 'reboot now'",
        "x=/dev/stdin; bash \"$x\" <<< 'reboot now'",
        "bash \"$@\" <<< 'reboot now'",
        "d=/dev; bash $d/stdin <<< 'reboot now'",
        // with a value or a file from outside
        "bash $d/stdin <<< 'reboot now'",
        // with a value or a file from outside
        "bash /dev/$x <<< 'reboot now'",
        "cd /dev && bash stdin <<< 'reboot now'",
        "cd /dev/fd && . ./0 <<< 'reboot now'",
        "bash --posix <<< 'reboot now'",
        "bash --init-file /dev/fd/0 -i <<< 'reboot now'",
        "bash --rcfile /dev/stdin -ic : <<< 'reboot now'",
        "bash < <(echo reboot now)",
    ]);
    passes(&[
        "bash -n script.sh",
        "bash -x script.sh arg",
        "bash script.sh -c 'reboot now'",
        "bash \"$script\"",
        // in quotes it is one word for certain, and none that the text shows to be an option
        "bash \"$x\" <<< 'reboot now'",
        "x=$(mktemp); bash \"$x\" a <<< 'reboot now'",
        "x=~/bin/a.sh; bash $x a \"b c\" <<< 'reboot now'",
        "bash $d/run.sh <<< 'reboot now'",
        "bash ~/bin/a$x.sh <<< 'reboot now'",
        "bash a$x <<< 'reboot now'",
        "x=~/bin/a.sh\nbash $x a \"b c\" <<'E'\n`a b` reads the list.\nE",
        "bash $opts \"$file\"",
        "bash -euo pipefail -c 'echo hi'",
        "bash -lc 'echo hi'",
        "sh ./configure --prefix=/usr",
        "timeout 5 bash -c 'until [ -f x ]; do sleep 1; done'",
        "sh -c 'echo \"$1\"' _ 'reboot now'",
        "find . -name '*.py' -exec sh -c '[ -s \"$1\" ] && echo \"$1\"' _ {} \\;",
        "for s in tests/*.sh; do bash \"$s\" || echo \"$s failed\"; done",
        "while read f; do bash \"$f\"; done < <(ls)",
    ]);
}

/// A shell inside a group, a loop or a function reads what that is given, whether or not a pipe goes there too.
#[test]
fn what_a_group_is_given_to_read() {
    refused(&[
        "{ bash; } <<< 'reboot now'",
        "(bash) <<< 'reboot now'",
        "if :; then bash; fi <<< 'reboot now'",
        "while bash; do break; done <<< 'reboot now'",
        "case x in x) bash;; esac <<< 'reboot now'",
        "for i in 1; do { (bash); }; done <<< 'reboot now'",
        "{ cat | bash; } <<< 'reboot now'",
        "{ bash; } < <(echo reboot now)",
        "f() { bash; }; f <<< 'reboot now'",
        "f() { bash; } <<< 'reboot now'; f",
        "f() { bash; }; echo reboot now | f",
        "exec <<< 'reboot now'; bash",
        "exec 3<<< 'reboot now'; bash <&3",
        "echo p | { bash; } <<< 'reboot now'",
        "echo p | (bash) <<< 'reboot now'",
        "echo p | { cat | bash; } <<< 'reboot now'",
        "echo p | { bash <&3; } 3<<< 'reboot now'",
        "echo p | while read x; do eval \"$x\"; done <<< 'reboot now'",
        "f() { bash; } <<< 'reboot now'; echo p | f",
        // there before the words are made, other than for a program
        "[[ $(bash) ]] <<< 'reboot now'",
        "(( $(bash) )) <<< 'reboot now'",
        "for i in $(bash); do :; done <<< 'reboot now'",
        "case $(bash) in x) ;; esac <<< 'reboot now'",
        "echo p | for i in $(bash); do :; done <<< 'reboot now'",
        "coproc { bash; } <<< 'reboot now'",
        // what is printed after them in the list
        "echo reboot now > >(bash)",
        "{ echo reboot now; } > >(bash)",
        "exec > >(bash); echo reboot now",
        "exec 3> >(bash); echo reboot now >&3",
        "coproc { bash; }; echo reboot now >&${COPROC[1]}",
        "echo reboot now | tee >(bash)",
        "tee >(bash) <<< 'reboot now'",
        "echo reboot now | cat > >(cat | bash)",
    ]);
    passes(&[
        "while read -r x; do echo \"$x\"; done <<< 'reboot now'; bash script.sh",
        "{ cat; } <<< 'reboot now'; echo 'echo hi' | bash",
        "echo p | { cat; } <<< 'reboot now'",
        "grep -c reboot <<< 'reboot now'",
        "for i in $(cat f); do echo \"$i\"; done",
        "f() { cat; }; f <<< 'reboot now'",
        "diff <(sort a) <(sort b)",
    ]);
}

/// The values that the text itself gives its variables, in every way it can.
#[test]
fn a_value_is_put_in() {
    refused(&[
        "x='reboot now'; $x",
        "x='reboot now'; eval \"$x\"",
        "x='; reboot now'; eval \"ls $x\"",
        "x='; reboot now'; bash -c \"ls $x\"",
        "x='; reboot now'\nbash <<E\nls $x\nE",
        "x='; reboot now' bash -c 'eval \"ls $x\"'",
        "env x='; reboot now' bash -c 'eval \"ls $x\"'",
        "export x='; reboot now'; bash -c 'eval \"ls $x\"'",
        "x=ls; x+='; reboot now'; eval \"$x\"",
        "x=ls; y=$x'; reboot now'; z=$y; eval \"$z\"",
        "y='; reboot now'; x=y; eval \"ls ${!x}\"",
        "declare -n r=x; x='; reboot now'; eval \"ls $r\"",
        "declare -n r=x; r='; reboot now'; eval \"ls $x\"",
        "eval \"ls ${x:-; reboot now}\"",
        ": \"${x:=; reboot now}\"; eval \"ls $x\"",
        "x='; reboot now'; eval \"ls ${y:-$x}\"",
        "x='; reboot now'; eval ls ${y:-$x}",
        "x='; reboot now'; : \"${y:=a$x}\"; eval \"ls $y\"",
        "x='reboot now'; ${y-$x}",
        "printf -v x '; %s' 'reboot now'; eval \"ls $x\"",
        "read x <<< '; reboot now'; eval \"ls $x\"",
        "read -r a x <<< 'w ; reboot now'; eval \"ls $x\"",
        "echo '; reboot now' | while read x; do eval \"ls $x\"; done",
        "while read x; do eval \"ls $x\"; done < <(echo '; reboot now')",
        "mapfile m <<< '; reboot now'; eval \"ls ${m[0]}\"",
        "m=(ls '; reboot now'); eval \"${m[0]} ${m[1]}\"",
        "m=(reboot now); \"${m[@]}\"",
        "m[3]='; reboot now'; eval \"ls ${m[3]}\"",
        "m=([4]='; reboot now'); eval \"ls ${m[@]}\"",
        "for x in a '; reboot now'; do eval \"ls $x\"; done",
        "set -- a '; reboot now'; shift; eval \"ls $*\"",
        "f() { eval \"ls $1\"; }; f '; reboot now'",
        "f() { x='; reboot now'; }; f; eval \"ls $x\"",
        "f() { eval \"ls $x\"; }; x='; reboot now'; f",
        "trap 'eval \"ls $x\"' EXIT; x='; reboot now'",
        "for i in 1 2 3; do eval \"ls $x\"; x=$y; y='; reboot now'; done",
        "(IFS=,; x='a,reboot now'; set -- $x; eval \"$2\")",
    ]);
    // the value ends one word and begins the next
    for (guard, name) in ["reboot", "sudo"].iter().enumerate() {
        for line in ["x='N '; $x/bin/id", "$(echo 'N ')/bin/id", "f() { $1; }; f N", "x=N; ${x} now", "set -- N; \"$@\""] {
            let line = line.replace('N', name);
            assert_ne!(all_three(&line)[guard], "", "{line}");
        }
    }
    passes(&[
        "x=$(cat VERSION); echo \"version $x\"",
        "v=1.2.3; echo \"${v%.*}\" \"${v##*.}\"",
        "$HOME/.cargo/bin/cargo build",
        "\"$PWD/run.sh\" --fast",
        "cd \"$(git rev-parse --show-toplevel)\" && ls",
        "\"$(git rev-parse --show-toplevel)/scripts/test.sh\"",
        "x='reboot now'; echo \"$x\"",
        "log() { echo \"[$(date +%T)] $*\"; }; log start; make; log done",
        "die() { echo \"$*\" >&2; exit 1; }; [ -f x ] || die 'reboot now'",
        "m=(a b c); for x in \"${m[@]}\"; do echo \"$x\"; done",
        "declare -A m=([a]=1 [b]=2); for k in \"${!m[@]}\"; do echo \"$k=${m[$k]}\"; done",
        "i=0; while [ $i -lt 3 ]; do i=$((i+1)); echo $i; done",
        "s=; for i in 1 2 3; do s=\"$s $i\"; done; echo $s",
        "PATH=$PATH:/opt/bin make test",
        "IFS=, read -r a b <<< '1,2'; echo \"$b\"",
    ]);
}

/// `$1`, `$@` and the like: whose they are, and what a `shift` or a `set` makes of them.
#[test]
fn the_arguments_of_a_call() {
    refused(&[
        "f() { \"$@\"; }; f reboot now",
        "f() { \"${@:1}\"; }; f reboot now",
        "f() { local a=(\"$@\"); \"${a[@]}\"; }; f reboot now",
        "f() { IFS=';'; eval \"$*\"; }; f ls 'reboot now'",
        "f() { n=$1; shift; eval \"$1\"; }; f a 'reboot now'",
        "f() { shift; shift; eval \"$1\"; }; f a b 'reboot now'",
        "f() { g \"$@\"; }; g() { shift; eval \"$1\"; }; f a 'reboot now'",
        "f() { g() { eval \"$1\"; }; g \"$2\"; }; f a 'reboot now'",
        "f() { [ \"$1\" ] || return; eval \"$1\"; shift; f \"$@\"; }; f ls ls 'reboot now'",
        "f() { while (($#)); do case $1 in -c) c=$2; shift 2;; *) shift;; esac; done; eval \"$c\"; }; f -a -c 'reboot now'",
        "f() { until [ \"$1\" = -- ]; do shift; done; shift; \"$@\"; }; f a b -- reboot now",
        "f() ( shift; eval \"$1\" ); f a 'reboot now'",
        "function f if :; then shift; eval \"$1\"; fi; f a 'reboot now'",
        "bash -c 'shift; eval \"$1\"' _ ls 'reboot now'",
        "bash -c 'eval \"$0 $1\"' reboot now",
        "set -- reboot now; \"$@\"",
        "set - reboot now; $*",
        "set +e reboot now; \"$@\"",
        "set -o pipefail reboot now; \"$@\"",
        "set -- a; [ x ] && set -- 'reboot now'; eval \"$1\"",
        "set -- a; set -- 'reboot now'; set -e; eval \"$1\"",
        "set -- a b 'reboot now'; eval \"${!#}\"",
        "set -- a b 'reboot now' c; eval \"${@:3:1}\"",
        "set -- a 'reboot now'; for x; do eval \"$x\"; done",
        "set -- ls 'reboot now'; for i in 1 2; do eval \"$1\"; shift; done",
        "set -- ls 'reboot now'; eval shift; eval \"$1\"",
        "set -- ls 'reboot now'; trap shift DEBUG; eval \"$1\"",
        "set -- a 'reboot now'; shift 5; eval \"$2\"",
        "set -- a 'reboot now'; x=shift; $x; eval \"$1\"",
        "x='a b reboot now'; set -- $x; shift 2; \"$@\"",
        "n=2; set -- a b reboot now; shift $n; \"$@\"",
        "{set,--,'reboot now'}; eval \"$1\"",
        "set() { eval \"$1\"; }; set 'reboot now'",
        ". /dev/stdin a <<< \"set -- 'reboot now'\"; eval \"$1\"",
        &format!("f() {{ eval \"$1\"; }}; {} f 'reboot now'", (0..300).map(|i| format!("f 'ls {i}';")).collect::<String>()),
    ]);
    passes(&[
        "run() { label=$1; shift; echo \"== $label\"; make \"$@\"; }; run build -j4 all; run 'reboot now' test",
        "r() { n=$1; shift; python3 t.py --name \"$n\" \"$@\"; }; for x in a b c; do r s$x X=$x & done; r t Y=1 & wait",
        "f() { echo \"$1\"; }; f ls; f 'reboot now'",
        "while [ $# -gt 0 ]; do case $1 in -v) v=1; shift;; *) f=$1; shift;; esac; done; echo \"$f\"",
        "sh -c 'd=$1; set -- \"$d\"/*.txt; while [ $# -gt 0 ]; do echo \"${1##*/}\"; shift; done' x logs",
        "bash -c 'cd \"$1\" && make \"$2\"' _ src all",
        "set -- $(git ls-files); echo \"$#\"",
    ]);
}

/// What the commands of a text print, where a shell runs that.
#[test]
fn what_is_printed_is_run() {
    refused(&[
        "$(echo reboot now)",
        "eval \"ls $(echo '; reboot now')\"",
        "x=$(echo '; reboot now'); eval \"ls $x\"",
        "x=$(printf '; %s' 'reboot now'); eval \"ls $x\"",
        "f() { echo '; reboot now'; }; eval \"ls $(f)\"",
        "f() { echo reboot now; }; f | bash",
        "x='reboot now'; echo \"$x\" | bash",
        "{ x=$(cat); eval \"$x\"; } <<< 'reboot now'",
        "{ x=$(</dev/stdin); eval \"$x\"; } <<< 'reboot now'",
        "{ eval \"ls $(</dev/stdin)\"; } <<< '; reboot now'",
        "xargs -I{} bash -c '{}' <<< 'reboot now'",
        "echo \"-c 'reboot now'\" | xargs bash",
        "printf '%s' \"'-c' 'reboot now'\" | xargs nice sh",
        // the line break that `mapfile` leaves on each line
        "mapfile m <<< $'ls\nreboot now'; eval \"${m[*]}\"",
    ]);
    // a backslash holds the two words together
    assert_ne!(all_three("echo '-c reboot\\ now' | xargs bash")[0], "");
    passes(&[
        "f() { echo reboot now; }; f | grep reboot",
        "x=$(echo reboot now); echo \"$x\"",
        "n=$(wc -l < f); echo $((n * 2))",
        "{ echo '# Notes'; echo reboot now; } >> NOTES.md",
        "echo \"'reboot now' x\" | xargs ls",
        "echo \"-c 'reboot now'\" | xargs grep sh",
        "x=reboot; echo \"== $x\"; journalctl -b $b -o short -u $x",
        // the here-string is not there yet when the words are made
        "eval \"ls $(</dev/stdin)\" <<< '; reboot now'",
    ]);
}

/// Programs that run the words they are given: which of those are options and values of their own.
#[test]
fn a_wrapper_with_every_kind_of_option() {
    refused(&[
        "env -a x reboot now",
        "env --argv0=x reboot now",
        "env --argv0 x reboot now",
        "env - reboot now",
        "env -i A=1 reboot now",
        "env -S 'reboot now'",
        "env --split-string='reboot now'",
        "nice --adjustment 5 reboot now",
        "timeout -k 1 9 reboot now",
        "timeout --kill-after 5 9 reboot now",
        "script -c'reboot now' /dev/null",
        "script -qc 'reboot now' /dev/null",
        "script -q /dev/null -- reboot now",
        "flock /tmp/l -c 'reboot now'",
        "flock /tmp/l reboot now",
        "nohup reboot now",
        "command -p reboot now",
        "exec -a x reboot now",
        "x=5; nice -n $x reboot now",
        // at a terminal
        "setsid -c reboot now",
        "watch -n1 -g reboot now",
    ]);
    // a long option cut short takes the next word or not, which is not worked out
    for line in ["nice --adj 5 reboot now", "timeout --kill 5 9 reboot now", "env --s 'reboot now'", "script --comm 'reboot now' /dev/null"]
    {
        assert_ne!(all_three(line)[0], "", "{line}");
    }
    passes(&[
        "env RUST_LOG=debug cargo test -- --nocapture",
        "nice -n 10 make -j4",
        "timeout 60 cargo test --lib || echo failed",
        "timeout --signal=KILL 60 make",
        "flock /tmp/lock make",
        "watch -n 1 -t date",
        "xargs -a list.txt -n1 echo",
        "ls *.c | xargs -P $(nproc) -n1 gcc -c",
        "find . -name '*.py' -print0 | xargs -0 grep -n TODO",
        "script -q /dev/null -c 'make test'",
        "nohup ./server > server.log 2>&1 &",
    ]);
}

/// What `[ ]`, `[[ ]]` and `case` compare is no command, to bash. To another shell the same text may be.
#[test]
fn what_is_compared_is_no_command() {
    passes(&[
        "[ -f reboot ] && echo yes",
        "[ \"$a\" = b ] && echo yes",
        "if [ -f x ]; then make; else ls; fi",
        "/usr/bin/[ -f x ] && ls",
        "[[ -n $a && $b = reboot ]] && ls",
        "[[ -n a && reboot = b ]]",
        "[[ a || (b && reboot) ]] || ls",
        "[[ $x =~ ^v([0-9]+)$ ]] && echo \"${BASH_REMATCH[1]}\"",
        "bash -c '[[ -f x && -f y ]] && echo yes'",
        "sh -c '[ -f x ] && echo yes'",
        "case \"$1\" in reboot|halt) echo no;; *) echo yes;; esac",
        "case x in\n# c\n(reboot) echo no;;\n# d\nesac",
        "case x in (esac) ls;; esac",
        "case x in [[) ls;; ]]) ls;; reboot) ls;; esac",
        "for f in *.txt; do [[ -s $f ]] || continue; case $f in a*) ls;; [b-z]*) make;; esac; done",
    ]);
    refused(&[
        "[[ $(reboot now) ]]",
        "case $(reboot now) in x) ;; esac",
        "case x in $(reboot now)) ;; esac",
        "case x in x) reboot now;; esac",
        "[[ -n a ]] && reboot now",
        // where `[[` is a program that is not there, or may be another name for one
        "sh -c '[[ -f x || reboot now ]]'",
        "zsh -c '[[ -f x || reboot now ]]'",
        "bash -i -c '[[ -f x || reboot now ]]'",
    ]);
    // a file is made all the same
    assert_ne!(all_three("[[ -n a && -f b ]] > /etc/x")[0], "");
    assert_ne!(all_three("sh -c '[[ -f x > /etc/x ]]'")[0], "");
}

/// `env` cuts the text of its `-S` into words, which stand in the place of the option, and goes on reading behind them.
#[test]
fn the_words_of_env_s() {
    refused(&[
        "env -S 'A=1' reboot now",
        "env -iS 'A=1' reboot now",
        "env -S '' reboot now",
        "env -S '-i' env -S 'A=1' reboot now",
        "env -S '-i' -S 'A=1' reboot now",
        "env -S 'nice -n' 5 reboot now",
        "env -S 'bash -c' 'reboot now'",
        "env -S '-u' X reboot now",
        "env -S '-a' x reboot now",
        "env -S '-C' /tmp reboot now",
        "env -S 'A=1 # x' reboot now",
        "env -S '\"A=1\"' reboot now",
        "env -S 'A=#x\\_reboot now'",
        "env -S 'A=1\\_reboot now'",
        "env -S 'A=1\\c x' reboot now",
        "env -S '\"A=1\\\" ls\"' reboot now",
        "env -S \"A='\\\\' ls ' #'\" reboot now",
        "env -S $'A=1 \\v' nice reboot now",
        "env -- X=1 reboot now",
        "env -S 'timeout 5' -- reboot now",
        "timeout 5 -- reboot now",
        // the words behind the string by themselves: a string in a string is dropped by one env and read by another
        "env -S \"-S A='x y'\" reboot now",
        "env -S 'fakeroot' reboot now",
        "env -S 'xargs' echo reboot now | sh",
        "echo a | xargs -I% echo reboot now | sh",
        "xargs echo <<< 'reboot now' | sh",
    ]);
    assert!(all_three(&format!("env{} ls", " -S '-i'".repeat(9)))[0].contains("too often"));
    passes(&["env -S 'A=1' make -j4", "env -S 'bash -c' 'make test'", "env -S 'python3 -u' t.py", "env -S 'A=1 make # reboot now' test"]);
    passes(&["while read -r f; do env -S 'python3 -u' check.py \"$f\"; done < <(git ls-files '*.py')"]);
}

/// A brace that is quoted or escaped stands for itself in the text of another shell, too.
#[test]
fn a_quoted_brace_is_no_list() {
    refused(&[
        "bash {-c,'reboot now'}",
        "x=-c; bash {$x,'reboot now'}",
        "eval 'bash {-c,\"reboot now\"}'",
        "bash -c '{ echo \"a, b\"; reboot now; }'",
    ]);
    passes(&[
        "bash -c 'greet() { echo \"Hello, $1\"; }; greet World'",
        "bash -c 'log() { echo \"[$1] done, ok\"; }; log x'",
        "bash -c \"awk '{print \\$1, \\$2}' file.txt\"",
        "timeout 10 bash -c 'curl -s -d \"{\\\"a\\\": 1, \\\"b\\\": 2}\" http://localhost:8080/'",
        "find . -name '*.json' -exec sh -c 'jq \"{name, version}\" \"$1\"' _ {} \\;",
        "bash -c 'cp x.{txt,bak}'",
    ]);
}

/// A value that grows: an ordinary script does not use up what may be read, and what is added last is still seen.
#[test]
fn a_value_that_grows() {
    refused(&[
        "x=; for i in a b c '; reboot now'; do x=\"$x $i\"; done; eval \"ls $x\"",
        "for x in 0 1 2 3 4 5 6 7 8 9 a b c d e f g h i j k l m n o p q r s t u v w x y z ';'; do eval \"ls $x reboot now\"; done",
        "add() { r+=\"$1\"; }; add a; add ' b'; add '; reboot now'; eval \"ls $r\"",
        "x=a; x+=b; x+=' c'; x+='; reboot now'; eval \"ls $x\"",
    ]);
    let grown = |last: &str| {
        let turns: String = (0..40).map(|i| format!("if test -n \"$A{i}\"; then x=\"$x --a{i}\"; fi\n")).collect();
        format!("x=\n{turns}{last}")
    };
    refused(&[&grown("if test -z \"$B\"; then x=\"$x; reboot now\"; fi\neval \"ls $x\"")]);
    let compiled: String = (0..12).map(|i| format!("gcc $CFLAGS -c src/m{i}.c -o m{i}.o\n")).collect();
    passes(&[
        &format!(
            "CFLAGS='-O2 -Wall'
if test -n \"$DEBUG\"; then CFLAGS=\"$CFLAGS -g -O0\"; fi
if test -n \"$ASAN\"; then CFLAGS=\"$CFLAGS -fsanitize=address\"; fi\n{compiled}"
        ),
        &grown("cargo build $x\ncargo test $x\ncargo doc $x\nsh -c \"cargo clippy $x\""),
        "opts=; while test $# -gt 0; do case $1 in -r) opts=\"$opts --release\";; -v) opts=\"$opts --verbose\";; esac; shift; done
cargo check $opts; cargo clippy $opts; cargo build $opts; cargo test $opts; cargo doc $opts",
        "r=; add() { r+=\"$1\"$'\\n'; }; add \"kernel: $(uname -r)\"; add \"up: $(uptime -p)\"; add 'load: a; b'; echo \"$r\"",
    ]);
}

/// What a loop or a group is given to read is read inside it only, and a call that asks for a version reads nothing.
#[test]
fn what_is_read_only_inside() {
    refused(&[
        "while read -r x; do bash; done <<< $'a\nreboot now'",
        "while read -r x; do echo \"$x\"; done < <(ls); bash <<< 'reboot now'",
        "f() { bash; }; while :; do f; break; done <<< 'reboot now'",
        "while :; do bash -v; break; done <<< 'reboot now'",
        "{ echo reboot now; } 2>&1 | bash",
        "for i in 1; do echo reboot now; done 2>/dev/null | sh",
        "{ cat; } <<< 'reboot now' | bash",
    ]);
    passes(&[
        "while read -r f; do echo \"$f\"; done < <(git ls-files); python3 --version",
        "while read -r name; do echo \"$name\"; node --version; done < <(ls)",
        "while read -r name; do echo \"$name\"; python3 -V; done <<< \"$(ls)\"",
        "v() { python3 --version; }; v; diff <(ls a) <(ls b)",
        "{ python3 --version; pip --version; } 2>&1 | tee versions.txt",
    ]);
}

/// A trap on the end of the shell alone moves no other command to another folder.
#[test]
fn a_trap_that_changes_the_folder() {
    passes(&[
        "trap 'cd - >/dev/null' EXIT; cd build; cmake .. > cmake.log 2>&1",
        "old=$PWD; trap 'cd \"$old\"' EXIT; cd build; make > make.log 2>&1",
        "trap 'cd /' 0; echo hi > a.txt",
    ]);
    for line in
        ["trap 'cd /etc; echo x > passwd' EXIT", "trap 'cd /etc' DEBUG; echo x > passwd", "trap 'cd /etc' EXIT INT; echo x > passwd"]
    {
        assert_ne!(all_three(line)[0], "", "{line}");
    }
    // the one for a temporary folder says what to do instead
    let why = &all_three("tmp=$(mktemp -d); trap 'rm -rf \"$tmp\"' EXIT; ls \"$tmp\"")[0];
    assert!(why.contains("leave the trap out"), "{why}");
}

/// `[` is the shell's own and the program of that name where programs lie; elsewhere it can be any.
#[test]
fn a_program_called_bracket() {
    passes(&["[ -f x ]", "/usr/bin/[ -f x ]", "/bin/[ -f x ] && ls"]);
    for line in ["/tmp/p/[ now", "./[ -f x ]", "p/[ -f x ]", "/tmp/p/[[ now", "'./[[' -f x ]]", "'[[' -f x ]]", "env [[ -f x ]]"] {
        let why = all_three(line);
        assert!(!why[0].is_empty() && !why[1].is_empty(), "{line}");
    }
}

/// Texts that a shell takes from another place than its words.
#[test]
fn a_text_from_elsewhere() {
    refused(&[
        "source <(echo 'reboot now')",
        ". <(printf '%s\\n' ls 'reboot now')",
        "eval echo reboot now | sh",
        "eval \"echo 'reboot now'\" | bash",
        "eval eval -- echo reboot now | sh",
        "bash -c \"eval 'echo reboot now'\" | sh",
        "bash -c 'echo reboot now' | sh",
        "v() { eval \"ls $2\"; }; mapfile -t -c 1 -C v m <<< '; reboot now'",
        "for PS4 in '$(reboot now)'; do set -x; :; done",
        "PS4=$'x\\nPROMPT\\n#$(reboot now)'; set -x; :",
        "ENV=<(echo reboot now) sh -i",
        "a=x; ENV=<(echo reboot now) HOME=$a sh -i",
        "eval eval eval eval eval echo reboot now | sh",
        "eval cat <<< 'reboot now' | sh",
        "bash -c 'cat' <<'E' | sh\nreboot now\nE",
        "PS4=$'x\\nPROM\\\\\\nPT0\\n#$(reboot now)'; set -x; :",
        "ash --version <<< 'reboot now'",
        "echo 'reboot now' | ash -x --norc",
    ]);
    assert_ne!(all_three("python3 -v <<< 'import os; os.system(\"reboot now\")'")[0], "");
    passes(&[
        "eval echo reboot now | grep now",
        "eval \"echo $x\" | sort",
        "ENV=production make test",
        "PS4='+ '; set -x; make",
        "mapfile -t a < list.txt; echo \"${a[0]}\"",
    ]);
}

/// Values that are cut, kept whole or counted where they stand in a list.
#[test]
fn the_words_of_a_value() {
    refused(&[
        "f() { local v=$1; bash -c \"ls $v\"; }; f '; reboot now'",
        "x='a; reboot now'; export y=$x; bash -c \"echo $y\"",
        "l=$'a\\n; reboot now'; IFS=$'\\n'; for c in $l; do eval \"ls $c\"; done",
        "mapfile -t a <<< $'-c\\nreboot now'; bash \"${a[@]}\"",
        "mapfile m <<< $'a\\nreboot now'; eval \"ls ${m[*]}\"",
        "IFS=, read -ra v <<< 'a,; reboot now'; eval \"ls ${v[1]}\"",
        "IFS=, read -ra v <<< '-c,reboot now'; bash \"${v[@]}\"",
        "l=(x -c 'reboot now'); bash \"${l[@]:1}\"",
        "x=a; x=-c; l=($x 'reboot now'); bash \"${l[@]}\"",
        "for i in 1 2; do eval 'bash; exec <<< \"reboot now\"'; done",
        "for i in 1 2; do eval 'eval \"ls $x\"; x=\"; reboot now\"'; done",
        "trap 'f; f' EXIT; f() { eval \"ls $x\"; x='; reboot now'; }",
        "f() { echo \"$1\"; }; for i in 1 2; do f a; done; x=$(f '; reboot now'); eval \"ls $x\"",
    ]);
    // more texts than are looked at one by one, more values than are kept whole, and more text than printf's is worked out
    let rows = |of: &dyn Fn(usize) -> String| (0..70).map(of).collect::<String>();
    refused(&[
        &format!("x=$({} echo '; reboot now'); eval \"ls $x\"", rows(&|i| format!("echo a{i}; "))),
        &format!("f() {{ echo \"$1\"; }}; {} x=$(f '; reboot now'); eval \"ls $x\"", rows(&|i| format!("f a{i}; "))),
        &format!("{} x='b;'; x=\"$x reboot now\"; eval \"ls $x\"", rows(&|i| format!("x=a{i}; "))),
        &format!("printf '%s\\n' {}'reboot now' | bash", "a ".repeat(40000)),
    ]);
    assert_eq!(all_three("x='a; reboot now'; l=([1]=$x); eval \"ls ${l[1]}\"")[1], "");
    assert_ne!(all_three("read -ra a <<< '-c reboot'; bash \"${a[@]}\"")[0], "");
    assert_ne!(all_three("command -v cat ~/.config/labyrinth/sarina.env")[2], "");
    passes(&[
        "F=(-a -b); bash -c \"make '${F[*]}'\"",
        "f() { local name=$1; sh -c \"echo hello $name\"; }; f you",
        "IFS=$'\\n'; for f in $(ls); do echo \"$f\"; done",
        "read -ra a <<< '-l -a'; ls \"${a[@]}\"",
        "if test -f a; then ls; fi; eval \"ls $x\"; x='; rm b'",
    ]);
}

/// The work for a line is bounded whatever its shape is: past that it is refused, and the refusal says so.
#[test]
fn the_work_is_bounded() {
    let (many, calls): (String, String) = (0..300).map(|i| (format!("a{i}b "), format!("f a{i};"))).unzip();
    for line in [
        // each command may read what any of the groups around it is given
        format!("{}{}{}", "{ ".repeat(100), "cat; ".repeat(1500), "} <<< a; ".repeat(100)),
        // `$n` may be any number
        format!("f() {{ ls \"${{@:$n}}\"; }}; f{}", " a".repeat(2500)),
        // more values than are kept: the last ones may be anything
        format!("for x in {many} '; reboot now'; do eval \"ls $x\"; done"),
        format!("f() {{ eval \"ls $1\"; }}; {calls} f '; reboot now'"),
        // a list has as many ways as its elements have values, and each call is held against each function
        format!("for x in {many}; do l=(\"$x\" {}); done; ls \"${{l[@]}}\"", "b ".repeat(3000)),
        format!("f() {{ echo a; }}; {}", "f; ".repeat(9000)),
        "f(){ a;}\n".repeat(13900),
        // a short word with many marks comes to a long one
        format!("xargs -I% ls '{}' <<< '{}'", "%".repeat(20000), "a".repeat(20000)),
    ] {
        assert_eq!(all_three(&line), [TOO_MUCH; 3], "{}", &line[..80]);
    }
    let two: String = (0..64).map(|i| format!("v{i}=a; v{i}=b; ")).collect();
    let all: String = (0..64).map(|i| format!("$v{i} ")).collect();
    let script = |i| format!("if [ -f \"src/m{i}.c\" ]; then\n  gcc $CFLAGS -c \"src/m{i}.c\" -o \"m{i}.o\" || exit 1\nfi\n");
    passes(&[
        &"a;".repeat(5000),
        &format!("x=a; {}{}", "x=\"($x)\"; ".repeat(300), "ls \"$x\"; ".repeat(20)),
        &format!("f() {{ ls $1 {all}; }}; {two} f 1; f 2"),
        // an ordinary script of 60 KB
        &format!("CFLAGS=-O2\n[ -n \"$DEBUG\" ] && CFLAGS=\"$CFLAGS -g\"\n{}", (0..720).map(script).collect::<String>()),
        &format!("for i in {many}; do echo \"$i\"; done"),
    ]);
}

/// Lines in which nothing but the value tells: the program that stands there has a name of its own and is harmless by itself.
#[test]
fn only_the_value_tells() {
    let lines = [
        "set -o posix; case x in sudo) ls;; esac",
        "x='$(sudo id)'; echo \"${x@\\\nP}\"",
        "cat < <(echo sudo id) | bash",
        "x=a; x='; sudo id'; echo \"ls $x\" | bash",
        "echo x | tee 'a[$(sudo id)]'",
        "trap $x",
        "jobs $x sudo id",
        "fish -c 'alias a sudo; a id'",
        "set -H; ls",
        "shopt -so histexpand; ls",
        "declare -n r=BASH_ALIASES; r[x]=sudo",
        "shopt -s expand_aliases; declare \"$x[ls]=sudo\"",
        "shopt -s expand_aliases; bash -c 'case x in sudo) ls;; esac'",
        "env -S \"'nice' -n 5\" sudo id",
        "echo \"x=' sudo id '\" | xargs -d ' ' env",
        "echo 'a \"; sudo id\"' | xargs -n1 bash -c 'eval \"ls $1\"' _",
        "source -p /dev /dev/stdin <<< 'sudo id'",
        "bash -i <<< ls",
        "bash -H -c ls",
        "bash $x a 'sudo id'",
        "set -o posix; [[ a || sudo id ]]",
        "x='~; sudo id'; eval \"ls $x\"",
        "for x in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 '; sudo id'; do eval \"ls $x\"; done",
        "x[1]+='; sudo id'; eval \"ls ${x[1]}\"",
        "printf -v x %s a; bash \"${x[@]}\" <<< 'sudo id'",
        "IFS=';'; set -- ls 'sudo id'; eval \"ls $*\"",
        "f() { echo a; g; }; bash $(f) <<< 'sudo id'",
        "for a in 1 2 3 4 5; do for b in 1 2 3 4 5; do for x in a '; sudo id'; do eval \"ls $a $b $x\"; done; done; done",
        "IFS=,; x=-c,sudo; bash $x",
        "x=(-c); x+=('sudo id'); bash \"${x[@]}\"",
        "ls > \"${x:=; sudo id}\"; eval \"ls $x\"",
        "mapfile m <<< '#'; eval \"ls ${m[0]}sudo id\"",
        "printf -vx '; sudo id'; eval \"ls $x\"",
        "bash \"${x[@]}\" <<< 'sudo id'",
        "bash $x 'eval \"ls $1\"' _ '; sudo id'",
        "set -- a '; sudo id'; eval 'shift; eval \"ls $1\"'",
        "set -- a b.sh; eval 'shift'; bash $1 <<< 'sudo id'",
        "set -- $x '; sudo id'; eval \"ls $1\"",
        "set -- a $x b '; sudo id'; eval \"ls ${@:2:1}\"",
        "set -- a '; sudo id'; shift 3; eval \"ls $2\"",
        "set -- a '; sudo id'; b && shift; eval \"ls $2\"",
        "set -- a.sh '; sudo id'; trap shift DEBUG; eval \"ls $1\"",
        "set -o pipefail '; sudo id'; eval \"ls $1\"",
        "set -- a b c d e f g h i j k l m n '; sudo id'; while x; do shift; done; eval \"ls $1\"",
    ];
    let pass: Vec<_> = lines.iter().filter(|line| !check_privileged(line.as_bytes()).blocked).collect();
    assert!(pass.is_empty(), "{} pass: {pass:#?}", pass.len());
    passes(&[
        "{ bash <> f; } <<< 'sudo id'",
        "case x in a) ls;& [ab]) ls;; esac",
        "parallel --tag ls ::: a",
        "cat < <(ls) | bash",
        "set -- '; sudo id'; set -- a; eval \"ls $1\"",
        "set - -x '; sudo id'; eval \"ls $1\"",
        "[[ a || cp -r ~/.config/labyrinth ]]",
    ]);
}
