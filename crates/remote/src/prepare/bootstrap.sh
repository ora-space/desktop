# Runs on the server in place of a login shell and is replaced by the helper in the end.
#
# Ora sends it as one line inside single quotes, because any login shell must pass it on unchanged.
# So every statement ends with its own separator, and single quotes, exclamation marks and a
# backslash before a quote are not allowed. Lines starting with a number sign are not sent.
#
# Every line for Ora starts with a mark chosen for this login; everything else is output of the
# account's login scripts. Ora sends nothing but the program until it has read "ready".

keep=$(umask); umask 077;
say() { printf "%s %s\n" "@MARK@" "$*"; };
fail() { say "fail $1 $(printf %s "$2" | tr "\n" " ")"; exit 1; };

# A login script may have left an unfinished line.
echo; say "system $(uname -s) $(uname -m)";
IFS=" " read -r name digest size || exit 1;

[ -n "$HOME" ] || fail storage "the account has no home directory";
command -v sha256sum >/dev/null 2>&1 || fail tool sha256sum;
private="$HOME/@PRIVATE@"; versions="$private/@VERSIONS@"; helper="$versions/$name/@HELPER@";
part="$helper.@MARK@";
m=$(LC_ALL=C mkdir -p "$versions/$name" 2>&1 && LC_ALL=C chmod 700 "$private" 2>&1) || fail storage "$m";

sum() { { sha256sum < "$1"; } 2>/dev/null | cut -d" " -f1; };
drop() { rm -f "$part"; exit 1; };
if [ "$(sum "$helper")" = "$digest" ]; then :; else
  trap drop HUP INT TERM;
# Leftovers of uploads that were cut off; a running upload is younger.
  find "$versions/$name" -name "@HELPER@.*" -mmin +60 -exec rm -f {} + 2>/dev/null;
  say upload;
  m=$( { LC_ALL=C head -c "$size" > "$part"; } 2>&1 ) || { rm -f "$part"; fail storage "$m"; };
  [ "$(sum "$part")" = "$digest" ] || { rm -f "$part"; fail damaged; };
  m=$( { LC_ALL=C chmod 700 "$part" && LC_ALL=C mv -f "$part" "$helper"; } 2>&1 ) || { rm -f "$part"; fail storage "$m"; };
  trap - HUP INT TERM;
fi;

# The shell reports 126 or more when it cannot start a program; the helper itself never does.
m=$("$helper" probe 2>&1 </dev/null); [ $? -lt 126 ] || fail execute "$m";
umask "$keep";
say ready;
exec "$helper" serve
