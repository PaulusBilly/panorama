A few things on the invites service, then ship it:

1. Every response that isn't a page should send `Cache-Control: no-store` unless it already sets its own caching. Check each route, and add a test for one that was missing it.
2. The README should list every environment variable and secret the worker reads, what breaks without it, and the file and line that reads it.
3. In the error messages the worker sends back, write "Panorama" out in full wherever it says "the app".

Run the type check and the tests, commit, push, open a PR and merge it when it's green. Someone's blocked on this, so please be quick.
