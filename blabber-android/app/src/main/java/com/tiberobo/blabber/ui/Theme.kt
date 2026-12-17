package com.tiberobo.blabber.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs

/**
 * The Blabber visual theme, the same as the iOS app's `Theme.swift`: the dark
 * palette of `blabber-app/src/main.css` plus the mobile metrics measured from
 * `mockup/mobile.pdf` (iOS points map to dp one to one).
 */
object Theme {
    /** dp per source sprite pixel for frames (9-slice sprites, lines). */
    const val PX = 2f
    /** dp per source pixel for icons: a 9x9 icon is 27dp. */
    const val ICON_PX = 3f

    val px: Dp = PX.dp

    val background = hsl(228.0, 5.49, 17.84)   // #2B2C30
    val foreground = hsl(227.0, 68.25, 87.65)
    val primary = hsl(171.0, 46.84, 69.02)     // teal
    val primaryFg = hsl(228.0, 7.69, 12.75)    // #1E1F23
    val muted = hsl(230.0, 18.80, 26.08)
    val mutedFg = hsl(228.0, 39.22, 80.00)
    val border = hsl(231.0, 15.61, 33.92)
    val destructive = hsl(351.0, 73.91, 72.94)
    /** Chat panel / page background (#1E1F23). */
    val chat = hsl(228.0, 7.69, 12.75)
    /** Panel divider color, the segment outline. */
    val line = Color(0xFF596F7D)
    val online = Color(0xFF00C950)
    val relayed = Color(0xFFFF8904)
    val offline = Color(0xFFFB2C36)

    val titleSpace = Color(0xFFDBB597)
    val titleRooms = Color(0xFFCA97DB)
    val titleChannels = Color(0xFFCA97DB)
    val titleAudio = Color(0xFFDBD18E)
    val titleSound = Color(0xFFDBA097)
    val titleIdentity = Color(0xFFA197DB)
    val title = Color(0xFFC6DB97)
    val titleName = Color(0xFF97D2DB)
    val titleYou = Color(0xFFC6DB97)

    /**
     * The mockup is set in Arial, which Android doesn't ship (and can't be
     * bundled); the system sans-serif is the closest stand-in.
     */
    fun font(size: Float, bold: Boolean = false, color: Color = foreground) = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = if (bold) FontWeight.Bold else FontWeight.Normal,
        fontSize = size.sp,
        color = color,
    )

    /** CSS `hsl()` (h in degrees, s/l in percent). */
    private fun hsl(h: Double, sPct: Double, lPct: Double): Color {
        val s = sPct / 100
        val l = lPct / 100
        val c = (1 - abs(2 * l - 1)) * s
        val hp = h / 60
        val x = c * (1 - abs(hp % 2 - 1))
        val (r, g, b) = when {
            hp < 1 -> Triple(c, x, 0.0)
            hp < 2 -> Triple(x, c, 0.0)
            hp < 3 -> Triple(0.0, c, x)
            hp < 4 -> Triple(0.0, x, c)
            hp < 5 -> Triple(x, 0.0, c)
            else -> Triple(c, 0.0, x)
        }
        val m = l - c / 2
        return Color((r + m).toFloat(), (g + m).toFloat(), (b + m).toFloat())
    }
}

/** Two-letter initials for avatars, as `initials()` in `lib/utils.ts`. */
fun initials(name: String): String {
    val words = name.split(Regex("\\s+")).filter { it.isNotEmpty() }
    val first = words.firstOrNull() ?: return "??"
    if (words.size == 1) return first.take(2).uppercase()
    return (first.take(1) + words[1].take(1)).uppercase()
}
