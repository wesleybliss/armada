package com.gammagamma.armada.ui

import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PairedDevicesGridTest {
    @Test
    fun narrowAndPortraitPhoneWidthsStaySingleColumn() {
        for (width in listOf(0.dp, (-10).dp, 360.dp, 412.dp, 600.dp, 723.dp)) {
            assertEquals("Expected 1 column at $width", 1, pairedDeviceGridColumns(width))
        }
    }

    @Test
    fun mediumAndPortraitTabletWidthsUseTwoColumns() {
        for (width in listOf(724.dp, 800.dp, 862.dp, 1075.dp)) {
            assertEquals("Expected 2 columns at $width", 2, pairedDeviceGridColumns(width))
        }
    }

    @Test
    fun largeLandscapeTabletWidthsUseThreeColumns() {
        for (width in listOf(1076.dp, 1200.dp, 1379.dp, 1427.dp)) {
            assertEquals("Expected 3 columns at $width", 3, pairedDeviceGridColumns(width))
        }
    }

    @Test
    fun extraWideDesktopWidthsUseFourColumns() {
        for (width in listOf(1428.dp, 1600.dp)) {
            assertEquals("Expected 4 columns at $width", 4, pairedDeviceGridColumns(width))
        }
    }

    @Test
    fun nonPositiveMinCardWidthFallsBackToSingleColumn() {
        assertEquals(1, pairedDeviceGridColumns(1200.dp, minCardWidth = 0.dp))
        assertEquals(1, pairedDeviceGridColumns(1200.dp, minCardWidth = (-50).dp))
    }

    @Test
    fun breakpointsGuaranteeMinimumCardWidth() {
        for (width in listOf(724.dp, 1076.dp, 1428.dp)) {
            val cols = pairedDeviceGridColumns(width)
            val cardWidth =
                (width - HOME_HORIZONTAL_PADDING * 2 - PAIRED_GRID_SPACING * (cols - 1)) / cols
            assertTrue(
                "Expected cardWidth $cardWidth >= $PAIRED_GRID_MIN_CARD_WIDTH at $width ($cols cols)",
                cardWidth >= PAIRED_GRID_MIN_CARD_WIDTH,
            )
        }
    }
}
