# perry-options-example

A small pi package that shows the Perry Extensions page. It is a test fixture and an example for authors (see `docs/extensions.md`).

It has:

- Two flags: `--perry-example-loud` (boolean) and `--perry-example-name` (string).
- The command `/perry-hello` and the tool `perry_example_greeting`.
- A settings key `perryOptionsExample` with a JSON Schema (`settings.schema.json`). The `package.json` declares it in `perry.settings`.

## Install as a local package in a Perry workspace

1. Copy the folder into the runner of the workspace:
   `docker cp docker/runner/pi/examples/perry-options-example <runner container>:/ws/ext/perry-options-example`
   (make `/ws/ext` first with `docker exec <runner container> mkdir -p /ws/ext`).
2. In Perry, open Settings > Extensions of the workspace. Add the package `/ws/ext/perry-options-example`. Save.
3. Reload the page. The package shows as installed. The card "perry-options-example" shows the two flags and the settings form.
4. Set a flag and some settings. Save. Start a new session and send `/perry-hello`. The text follows the values.

Plain pi also works: put the same keys in `settings.json` and run `pi -e ./perry-options-example --perry-example-loud`.
