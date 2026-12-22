#!/usr/bin/env bash
# Keeps code for one OS in the crates for it (.github/workflows/ci.yml, job
# lint), so that a pull request to the other crates needs only Linux.
#
#   os-boundary.sh
#
# Fails, with the file and the line, on a `cfg` for an OS and on an OS-only
# API in any other Rust file, tests too. There are no exceptions today; one
# that must stay goes into `allowed`, with the reason.
set -euo pipefail
cd "$(dirname "$0")/../.."

# ether-os: what the other crates need from the OS.
# ether-supervisor, ether-release: programs and archives of their own, which
# the job `os` also tests on every OS.
allowed='^crates/(ether-os|ether-supervisor|ether-release)/'

git ls-files -z --cached --others --exclude-standard -- '*.rs' |
  ALLOWED="$allowed" perl -0ne '
    chomp;
    next if m{$ENV{ALLOWED}} || !-f;
    my $file = $_;
    open my $fh, "<", $file or die "$file: $!";
    my $text = do { local $/; <$fh> };
    # Comments may name them. The line breaks stay, for the line numbers.
    $text =~ s{^\s*//[^\n]*}{ my $c = $&; $c =~ s/[^\n]//g; $c }gme;
    my $os = qr/\b(?:windows|unix|target_os|target_family)\b/;
    my $parens = qr/(\((?:[^()]++|(?-1))*\))/;
    my %at;
    while ($text =~ /\bcfg(?:_attr)?!?\s*$parens/g) {
      my ($start, $in) = ($-[0], $1);
      $at{$start} = 1 if $in =~ $os;
    }
    my $api = qr/\bstd::os::|\bwindows_sys\b|\bwindows_service\b|\blibc::|\bnix::|\bUnix(?:Stream|Listener|Datagram)\b|\bsignal::unix\b|\bnamed_pipe\b/;
    $at{$-[0]} = 1 while $text =~ /$api/g;
    for my $pos (sort { $a <=> $b } keys %at) {
      my $line = 1 + (substr($text, 0, $pos) =~ tr/\n//);
      my ($code) = substr($text, $pos) =~ /^([^\n]*)/;
      print "$file:$line: $code\n";
      $bad = 1;
    }
    END {
      if ($bad) {
        print "\nCode for one OS belongs in crates/ether-os: put it there behind a plain\n",
          "function and call that. Pull requests test the other crates on Linux only.\n";
        exit 1;
      }
    }'
