#!/bin/sh
cat <<'EOF2'
@OS_NAME@ Live Quick Help

Install commands:
  disk-plan       plan, check and apply a disk layout (helper, or do it by hand)
  base-system     copy the system onto the disk and write its fstab
  system-setup    time zone, language, name, accounts and software
  boot-setup      make the disk start
  agent-install   let your AI agent do all of it over the network, and watch
  install-docs    the install guide on its own
  recpart / recstrap / recfstab / recchroot / recsetup   the steps by hand

On the install screen, its bottom line lists the keys. On a console that
runs the install screen, leaving the login shell (exit or Ctrl-D) brings
the screen back; the other consoles log root in to a shell.

On a serial console the install screen does not start by itself: run
  /@INSTALL_SCREEN@ --here
to start it on this console.

@SSH_HINT@
EOF2
