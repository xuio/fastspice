# FastSpice roadmap

These priorities guide testing and development. Release dates and supported
features are tracked in the [changelog](CHANGELOG.md).

| Priority | How to tell when it is done |
| --- | --- |
| Resolve the default-step boost discrepancy | The original [analytical deck](../tests/decks/analytic/boost_sync.net) passes the original current tolerance without a timestep override. |
| Improve model compatibility | Every newly supported construct has a small distributable regression case, a diagnostic for its unsupported variants and a documented support boundary. |
| Check each new binary distribution | Run a known circuit on each supported platform and verify measurements and file output. |
| Improve automated design searches | Add cases that reproduce real workflow failures, including failed measurements and declined models. Preserve the winning deck and per-design results. |

[Report a simulation problem](https://github.com/xuio/fastspice/issues/new?template=simulation.yml).
A minimal circuit, simulator versions and the measurement you expected are especially useful.
