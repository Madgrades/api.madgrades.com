# Proto organization

Read `SKILL.md` first. The protobuf skill covers proto design; this file
covers only where definitions go. The layout follows Google AIP-191 and the
Buf style guide.

## Rules

- **Directory matches package, package ends in a version.** Everything in
  `acme.api.v1` lives in `proto/acme/api/v1/` (AIP-191; Buf: "every file
  should live in a directory that matches its package name").
- **File names are `lower_snake_case.proto`** and never the version
  (`v1.proto` "creates bizarre imports in client libraries", AIP-191).
- **One file per service**, holding the service and its request and response
  messages: `order_service.proto`, `user_service.proto`. AIP-191: "API
  `service` definitions and associated RPC request and response `message`
  definitions should be defined in the same file."
- **One file per resource** (or per resource with its child messages):
  `order.proto`, `user.proto`.
- **No catch-all files.** Put new messages in the service or resource file
  they belong to, creating that file if needed.
- **Order inside a file** (AIP-191): syntax, package, imports sorted, file
  options, services (standard methods before custom ones), resource messages
  (parent before child), request and response messages in method order,
  other messages, top-level enums. `buf format` enforces the header part.
- **Same file options in every file of the package** (Buf: these "should
  have the same value, or all be unset, across every file that shares a
  package").

## Moving existing messages

Moving a message to another file in the same package keeps the wire format,
but it changes generated import paths and can trip `buf breaking`. Treat a
move as its own planned change with its own issue: regenerate the clients
and check every code generator still reaches every file. Do not mix it into
a feature change.
