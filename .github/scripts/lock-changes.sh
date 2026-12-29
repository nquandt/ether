#!/usr/bin/env bash
# The crates of the workspace that a change of Cargo.lock can affect
# (changes.sh runs this).
#
#   lock-changes.sh <the old Cargo.lock>
#
# Prints one crate on each line. A line `packages` comes too when the packages
# of other people changed, not only who uses them. The one line `everything`
# stands for a change that this script does not follow.
#
# - A package counts as changed with a new version, checksum or dependency.
# - It can turn on features in all packages below it, and Cargo.lock does not
#   say which. So these count as changed too, for each crate that uses them.
# - A crate with a new dependency on a package that was there before is only a
#   change of this crate, if a different crate asked for the same features
#   before. Else the package counts as changed.
set -euo pipefail
cd "$(dirname "$0")/../.."

# <crate> <package> <features>...: what each Cargo.toml asks for.
cargo metadata --locked --no-deps --format-version 1 |
  jq -r '.packages[] | .name as $crate | .dependencies[] | select(.path | not)
    | [$crate, .name, (if .uses_default_features then "default" else empty end), .features[]] | join(" ")' |
  perl -e '
    use strict;
    my (%asks, @old, @new);
    while (<STDIN>) {
      my ($crate, $package, @features) = split;
      $asks{$crate}{$package} //= {};
      $asks{$crate}{$package}{$_} = 1 for @features;
    }
    sub everything { print "everything\n"; exit }

    # The packages by name, version and source, and the rest of the file.
    sub lock {
      open my $fh, "<", shift or die "Cargo.lock: $!";
      my ($head, @blocks) = split /^\[\[package\]\]\n/m, do { local $/; <$fh> };
      my (%all, %ids);
      for (@blocks) {
        # A different table, such as [[patch.unused]].
        everything() if /^\[/m;
        my %p = /^(\w+) = "(.*)"$/gm;
        $p{id} = join " ", $p{name}, $p{version}, $p{source} ? "($p{source})" : ();
        $p{uses} = [/^ "(.+)",?$/gm];
        $all{$p{id}} = \%p;
        # Cargo writes only as much of it as it needs.
        push @{$ids{$_}}, $p{id} for $p{name}, "$p{name} $p{version}", $p{source} ? $p{id} : ();
      }
      for my $p (values %all) {
        for (@{$p->{uses}}) {
          my @found = @{$ids{$_} // []};
          everything() if @found != 1;
          $_ = $found[0];
        }
      }
      return ($head, \%all);
    }
    my ($old_head, $old) = lock($ARGV[0]);
    my ($new_head, $new) = lock("Cargo.lock");
    everything() if $old_head ne $new_head;

    # A crate of this workspace has no source.
    my %old_crates = map { $_->{name} => $_ } grep { !$_->{source} } values %$old;
    my %crates = map { $_->{name} => $_ } grep { !$_->{source} } values %$new;
    for (keys %crates) {
      everything() if $old_crates{$_} && $old_crates{$_}{version} ne $crates{$_}{version};
    }

    my %changed;
    for ([$old, $new], [$new, $old]) {
      my ($here, $there) = @$_;
      for my $p (grep { $_->{source} } values %$here) {
        my $q = $there->{$p->{id}};
        $changed{$p->{id}} = 1 if !$q || $p->{checksum} ne $q->{checksum} || "@{$p->{uses}}" ne "@{$q->{uses}}";
      }
    }

    my %affected;
    for my $crate (values %crates) {
      my $before = $old_crates{$crate->{name}};
      my %had = map { $_ => 1 } $before ? @{$before->{uses}} : ();
      my %has = map { $_ => 1 } @{$crate->{uses}};
      $affected{$crate->{name}} = 1 if !$before || grep { !$has{$_} } keys %had;
      for my $id (grep { !$had{$_} } keys %has) {
        $affected{$crate->{name}} = 1;
        my $p = $new->{$id};
        next if !$p->{source};
        my %asked = map { %{$asks{$_->{name}}{$p->{name}} // {}} }
          grep { my $c = $_; $c->{name} ne $crate->{name} && grep { $_ eq $id } @{$c->{uses}} } values %old_crates;
        $changed{$id} = 1 if grep { !$asked{$_} } keys %{$asks{$crate->{name}}{$p->{name}} // {"?" => 1}};
      }
    }

    # What is below <ids>, with them. A crate of the workspace is no way down:
    # changes.sh adds what depends on an affected crate.
    sub below {
      my ($all, @next) = @_;
      my %seen;
      while (defined(my $id = shift @next)) {
        next if !$all->{$id} || !$all->{$id}{source} || $seen{$id}++;
        push @next, @{$all->{$id}{uses}};
      }
      return \%seen;
    }
    for ([$old, \%old_crates], [$new, \%crates]) {
      my ($all, $here) = @$_;
      my $touched = below($all, keys %changed);
      for my $crate (values %$here) {
        my $uses = below($all, @{$crate->{uses}});
        $affected{$crate->{name}} = 1 if $crates{$crate->{name}} && grep { $touched->{$_} } keys %$uses;
      }
    }
    print "packages\n" if %changed;
    print "$_\n" for sort keys %affected;
  ' "$1"
