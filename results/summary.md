Timings: median over 3 suite runs of each run's median; range = min-max of the run medians.

| trace | events | impl | load+merge ms | range | file | steady heap | peak heap | peak RSS | text ok |
|---|---:|---|---:|---:|---:|---:|---:|---:|:-:|
| automerge-paper | 259,778 | egwalker | 2.54 | 2.25-2.59 | 217.3 kB | 1.1 MB | 2.3 MB | 5.2 MB | yes |
| automerge-paper | 259,778 | diamond-types | 2.03 | 1.43-2.43 | 106.2 kB | 1.4 MB | 1.9 MB | 5.1 MB | yes |
| automerge-paper | 259,778 | automerge | 366 | 329-384 | 129.1 kB | 43.1 MB | 246.6 MB | 322.2 MB | yes |
| automerge-paper | 259,778 | yrs | 3.08 | 2.61-3.52 | 223.4 kB | 2.4 MB | 2.6 MB | 5.7 MB | yes |
| seph-blog1 | 368,209 | egwalker | 3.66 | 2.49-3.80 | 276.2 kB | 1.7 MB | 4.1 MB | 6.7 MB | yes |
| seph-blog1 | 368,209 | diamond-types | 2.43 | 1.67-2.82 | 157.8 kB | 2.5 MB | 2.8 MB | 4.9 MB | yes |
| seph-blog1 | 368,209 | automerge | 236 | 145-273 | 220.4 kB | 28.6 MB | 151.9 MB | 189.2 MB | yes |
| seph-blog1 | 368,209 | yrs | 4.71 | 3.04-5.89 | 217.7 kB | 2.9 MB | 3.3 MB | 6.5 MB | yes |
| rustcode | 979,844 | egwalker | 3.50 | 1.98-4.40 | 569.3 kB | 1.5 MB | 3.0 MB | 6.3 MB | yes |
| rustcode | 979,844 | diamond-types | 2.52 | 1.47-3.04 | 179.5 kB | 1.8 MB | 2.3 MB | 5.6 MB | yes |
| rustcode | 979,844 | automerge | 258 | 154-262 | 219.4 kB | 8.0 MB | 92.1 MB | 105.4 MB | yes |
| rustcode | 979,844 | yrs | 2.53 | 1.60-2.98 | 168.5 kB | 2.1 MB | 2.3 MB | 5.3 MB | yes |
| sveltecomponent | 169,517 | egwalker | 1.03 | 0.78-1.18 | 115.1 kB | 535.0 kB | 1.2 MB | 3.9 MB | yes |
| sveltecomponent | 169,517 | diamond-types | 0.70 | 0.47-0.94 | 41.7 kB | 726.3 kB | 806.9 kB | 3.5 MB | yes |
| sveltecomponent | 169,517 | automerge | 55 | 37-69 | 66.1 kB | 3.8 MB | 28.5 MB | 37.7 MB | yes |
| sveltecomponent | 169,517 | yrs | 0.96 | 0.65-1.25 | 62.1 kB | 981.6 kB | 1.1 MB | 3.9 MB | yes |
| friendsforever | 26,078 | egwalker | 3.14 | 2.51-5.28 | 46.0 kB | 514.8 kB | 1.0 MB | 4.1 MB | yes |
| friendsforever | 26,078 | diamond-types | 2.91 | 1.72-3.54 | 35.7 kB | 737.0 kB | 2.1 MB | 4.7 MB | yes |
| friendsforever | 26,078 | automerge | 38 | 20-39 | 45.5 kB | 3.9 MB | 25.3 MB | 34.9 MB | yes |
| friendsforever | 26,078 | yrs | 0.49 | 0.28-0.78 | 38.7 kB | 456.4 kB | 494.9 kB | 3.5 MB | yes |
| clownschool | 24,326 | egwalker | 5.82 | 3.48-8.19 | 53.3 kB | 803.0 kB | 1.6 MB | 4.5 MB | yes |
| clownschool | 24,326 | diamond-types | 3.64 | 2.40-4.21 | 43.6 kB | 1.1 MB | 3.7 MB | 5.5 MB | yes |
| clownschool | 24,326 | automerge | 35 | 21-36 | 49.7 kB | 3.8 MB | 22.9 MB | 31.9 MB | yes |
| clownschool | 24,326 | yrs | 0.32 | 0.19-0.33 | 32.9 kB | 311.4 kB | 322.1 kB | 3.3 MB | yes |
| synth-2a | 100,001 | egwalker | 46 | 31-52 | 235.1 kB | 3.7 MB | 9.5 MB | 13.0 MB | yes |
| synth-2a | 100,001 | diamond-types | 17 | 10-18 | 176.6 kB | 5.4 MB | 7.9 MB | 9.9 MB | yes |
| synth-2a | 100,001 | automerge | 86 | 46-135 | 185.8 kB | 8.0 MB | 50.0 MB | 65.1 MB | len only |
| synth-2a | 100,001 | yrs | 9.75 | 5.61-11 | 336.8 kB | 5.1 MB | 5.9 MB | 9.7 MB | yes |
| synth-8a | 100,001 | egwalker | 155 | 84-204 | 269.3 kB | 4.4 MB | 14.6 MB | 18.5 MB | yes |
| synth-8a | 100,001 | diamond-types | 53 | 31-60 | 219.7 kB | 6.4 MB | 15.8 MB | 20.5 MB | yes |
| synth-8a | 100,001 | automerge | 88 | 49-98 | 201.8 kB | 8.1 MB | 52.8 MB | 72.2 MB | NO |
| synth-8a | 100,001 | yrs | 9.41 | 5.32-14 | 310.2 kB | 5.1 MB | 6.0 MB | 9.8 MB | len only |
| synth-16a-rare | 100,000 | egwalker | 305 | 153-364 | 274.1 kB | 4.5 MB | 14.9 MB | 19.3 MB | yes |
| synth-16a-rare | 100,000 | diamond-types | 85 | 43-89 | 224.8 kB | 6.4 MB | 15.8 MB | 19.8 MB | yes |
| synth-16a-rare | 100,000 | automerge | 99 | 51-131 | 197.8 kB | 8.2 MB | 53.2 MB | 72.6 MB | NO |
| synth-16a-rare | 100,000 | yrs | 15 | 7.46-19 | 302.4 kB | 5.1 MB | 5.9 MB | 10.0 MB | NO |

| trace | replay ms | replay ms (no fast path) | cached-text load ms | text-only heap | file w/ text | file deflate | slow events | resets |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| automerge-paper | 1.70 | 9.27 | 0.794 | 196.5 kB | 322.1 kB | 74.0 kB | 0 | 0 |
| seph-blog1 | 2.88 | 15 | 0.879 | 119.8 kB | 333.0 kB | 112.3 kB | 0 | 0 |
| rustcode | 2.31 | 12 | 0.971 | 124.1 kB | 634.5 kB | 142.0 kB | 0 | 0 |
| sveltecomponent | 0.71 | 4.59 | 0.278 | 26.8 kB | 133.5 kB | 30.6 kB | 0 | 0 |
| friendsforever | 3.03 | 4.45 | 0.217 | 37.4 kB | 67.4 kB | 25.3 kB | 17,046 | 131 |
| clownschool | 5.34 | 7.32 | 0.338 | 33.7 kB | 74.4 kB | 28.9 kB | 17,173 | 173 |
| synth-2a | 44 | 49 | 1.803 | 114.6 kB | 298.9 kB | 109.2 kB | 99,741 | 22 |
| synth-8a | 163 | 148 | 3.019 | 112.6 kB | 333.1 kB | 140.9 kB | 100,001 | 1 |
| synth-16a-rare | 269 | 276 | 3.414 | 108.2 kB | 337.9 kB | 145.3 kB | 100,000 | 1 |

| trace | impl | local edit ms |
|---|---|---:|
| automerge-paper | egwalker | 11 |
| automerge-paper | diamond-types | 13 |
| automerge-paper | automerge | 3360 |
| automerge-paper | yrs | 3593 |
| seph-blog1 | egwalker | 5.34 |
| seph-blog1 | diamond-types | 7.72 |
| seph-blog1 | automerge | 2889 |
| seph-blog1 | yrs | 3018 |
| rustcode | egwalker | 2.78 |
| rustcode | diamond-types | 13 |
| rustcode | automerge | 4558 |
| rustcode | yrs | 636 |
| sveltecomponent | egwalker | 0.95 |
| sveltecomponent | diamond-types | 2.35 |
| sveltecomponent | automerge | 680 |
| sveltecomponent | yrs | 172 |
