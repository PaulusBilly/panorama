Three things for this branch, then get it merged:

1. In the messages people see, "Try again." should read "Try once more." Only the sentence in panorama-app's messages. Buttons labelled "Try again" stay as they are, and so do comments. Update the tests that expect the old text.
2. "took too long" messages: some say what took too long and some don't. Tell me in the PR body which file and line each one is at and whether a test covers it.
3. Add a note about the wording to `crates/panorama-app/DESIGN.md`, wherever it talks about message copy.

Run the required checks, commit, push, open a PR and merge it when it's green. I'm waiting for this one to start the release.
