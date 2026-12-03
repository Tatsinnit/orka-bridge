# Artwork

The orca, chart and pod drawings are generated concept art that shows the direction; they'll be redrawn as
original artwork based on the Bridge mark before anything ships.

Each file is a transparent PNG whose alpha is the ink. `orca-dark.png` is the dark-theme drawing. The chart and pod are
palette PNGs of the theme's ink (#0b0b0c, and #f4f4f5 for `-dark`): `chart-faint*.png` and `pod-faint*.png` behind the
sidebar pages at the boards' strength (chart 16% ink, 20% in dark; pod 10% and 14%). `theme.test.ts` reads each file's
strongest palette entry to check text contrast over the artwork.
