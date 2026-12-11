package com.limelight.console;

import static com.limelight.console.HomeLibraryRowsTest.found;
import static com.limelight.console.HomeLibraryRowsTest.game;
import static com.limelight.nativeapi.NativeApiFixtures.library;
import static com.limelight.nativeapi.NativeApiFixtures.nativeHost;
import static com.limelight.nativeapi.NativeApiFixtures.ok;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertNotSame;
import static org.junit.Assert.assertSame;
import static org.junit.Assert.assertTrue;

import android.app.Application;
import android.content.Context;
import android.view.Gravity;
import android.view.LayoutInflater;
import android.view.View;
import android.view.ContextThemeWrapper;
import android.widget.FrameLayout;

import com.limelight.R;
import com.limelight.nativeapi.ConsoleSnapshot;
import com.limelight.nativeapi.NativeApiFixtures;
import com.limelight.nvstream.http.ComputerDetails;

import org.junit.After;
import org.junit.Before;
import org.junit.Rule;
import org.junit.Test;
import org.junit.rules.TemporaryFolder;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.List;

/** The TV library's cards: chips, the grey of a game not installed, the "All N" tile and the All games filters. */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = 29, application = Application.class, qualifiers = "w960dp-h540dp-television-xhdpi")
public class LibraryCardsTest {
    @Rule public TemporaryFolder temporary = new TemporaryFolder();

    private ConsoleRig rig;
    private Context context;
    private final List<String> opened = new ArrayList<>();
    private final List<String> games = new ArrayList<>();

    @Before
    public void setUp() throws Exception {
        rig = new ConsoleRig(temporary.newFolder());
        context = new ContextThemeWrapper(RuntimeEnvironment.getApplication(), R.style.AppTheme);
    }

    @After
    public void tearDown() {
        rig.close();
    }

    private void tower(List<String> features, String... list) {
        StringBuilder names = new StringBuilder("[\"library\"");
        for (String feature : features) names.append(",\"").append(feature).append('"');
        rig.transport.reply("tower", "capabilities", ok("{\"api_version\":1,\"features\":" + names + "],"
                + "\"permissions\":{\"list\":true,\"view\":true,\"launch\":true}}"));
        rig.transport.reply("tower", "library", ok(library("t", list)));
        rig.transport.reply("tower", "session", ok(NativeApiFixtures.IDLE));
    }

    private HomeModel model() throws Exception {
        return HomeModel.of(rig.repository.refresh(Collections.singletonList(nativeHost("tower", "Tower", true))),
                new HashSet<>(Collections.singletonList("tower")));
    }

    private ConsoleHomeAdapter adapter(HomeModel model) {
        ConsoleHomeAdapter adapter = new ConsoleHomeAdapter(context, null, uuid -> null, new ConsoleHomeAdapter.Listener() {
            @Override public void onGame(HomeModel.GameCard card) { games.add(card.title); }
            @Override public void onGameMenu(HomeModel.GameCard card) { }
            @Override public void onGameToggleFavourite(HomeModel.GameCard card) { }
            @Override public void onHost(HomeModel.HostCard card) { }
            @Override public void onHostOptions(HomeModel.HostCard card) { }
            @Override public void onAllGames(String filter) { opened.add(filter); }
        });
        adapter.setTelevision(true);
        adapter.submit(model);
        return adapter;
    }

    private ShelfAdapter.CardHolder card(ConsoleHomeAdapter adapter, String row, int card) {
        ConsoleHomeAdapter.ShelfHolder shelf = shelf(adapter, row);
        FrameLayout parent = new FrameLayout(context);
        ShelfAdapter.CardHolder holder = shelf.adapter.onCreateViewHolder(parent, shelf.adapter.getItemViewType(card));
        shelf.adapter.onBindViewHolder(holder, card);
        return holder;
    }

    private ConsoleHomeAdapter.ShelfHolder shelf(ConsoleHomeAdapter adapter, String row) {
        int at = -1;
        for (int i = 0; i < adapter.rowCount(); i++) {
            if (row.equals(adapter.rowKey(i))) at = i;
        }
        assertTrue(row + " is a shelf", at >= 0);
        ConsoleHomeAdapter.ShelfHolder shelf = adapter.onCreateViewHolder(new FrameLayout(context), 0);
        adapter.onBindViewHolder(shelf, at);
        return shelf;
    }

    private static int count(ConsoleHomeAdapter adapter, String row) {
        for (int i = 0; i < adapter.rowCount(); i++) {
            if (row.equals(adapter.rowKey(i))) return adapter.cardCount(i);
        }
        return -1;
    }

    /**
     * nightjar#346: a card holder keeps the Env of the adapter that made it. The wide hero's panel covers (98dp, the
     * hero's press) are COVER_GAME like a shelf's, so sharing the shelves' pool put small covers into shelves.
     */
    @Test
    public void theWideHerosPanelCoversNeverReturnIntoTheShelves() throws Exception {
        tower(Collections.emptyList(), game(1, "Doom", "steam", true, null));
        ConsoleHomeAdapter adapter = adapter(model());
        ConsoleHomeAdapter.ShelfHolder row = adapter.onCreateViewHolder(new FrameLayout(context), 0);
        ConsoleHomeAdapter.ShelfHolder otherRow = adapter.onCreateViewHolder(new FrameLayout(context), 0);
        ConsoleHomeAdapter.ShelfHolder wide = adapter.onCreateViewHolder(new FrameLayout(context), 2);
        assertSame("shelves share their cards", row.cards.getRecycledViewPool(), otherRow.cards.getRecycledViewPool());
        assertNotSame(row.cards.getRecycledViewPool(), wide.cards.getRecycledViewPool());
    }

    @Test
    public void aGameNotInstalledIsGreyFromTheBindAndSaysSoInItsChip() throws Exception {
        tower(Collections.emptyList(), game(1, "Portal", "steam", false, null), game(2, "Doom", "steam", true, null));
        ConsoleHomeAdapter adapter = adapter(model());
        ShelfAdapter.CardHolder doom = card(adapter, "shelf:store:steam", 0);
        ShelfAdapter.CardHolder portal = card(adapter, "shelf:store:steam", 1);
        assertNull("an installed poster keeps its colours", doom.image.getColorFilter());
        assertNotNull("a poster not installed is grey", portal.image.getColorFilter());
        assertEquals(View.VISIBLE, portal.store.getVisibility());
        assertEquals(context.getString(R.string.console_chip_not_installed), portal.store.getText().toString());
        assertNull("the foot's chip has words only", portal.store.getCompoundDrawablesRelative()[0]);
        // An installed game has nothing at its foot.
        assertEquals(View.GONE, doom.store.getVisibility());
        String description = portal.itemView.getContentDescription().toString();
        assertTrue(description, description.startsWith("Portal, Steam, "));
        assertTrue(description, description.contains(context.getString(R.string.console_chip_not_installed)));
        assertTrue(description, description.contains(context.getString(R.string.console_card_on_host, "Tower")));
        // The same holder, recycled for an installed game, loses the grey.
        ConsoleHomeAdapter.ShelfHolder shelf = shelf(adapter, "shelf:store:steam");
        ShelfAdapter.CardHolder reused = shelf.adapter.onCreateViewHolder(new FrameLayout(context),
                shelf.adapter.getItemViewType(1));
        shelf.adapter.onBindViewHolder(reused, 1);
        assertNotNull(reused.image.getColorFilter());
        shelf.adapter.onBindViewHolder(reused, 0);
        assertNull("the recycled poster keeps no grey", reused.image.getColorFilter());
        assertNotEquals(context.getString(R.string.console_chip_not_installed), reused.store.getText().toString());
    }

    /** Collided with every logotype on the real TV ("OCEA[badge]N"): a poster is its art, the hero's line names the store. */
    @Test
    public void aPosterCarriesNoStoreMarkAndTheHerosLineNamesTheStore() throws Exception {
        tower(Collections.emptyList(),
                "{\"install_id\":\"i1\",\"app_id\":1,\"title\":\"Tetris\",\"game_id\":\"g1\","
                        + "\"store\":{\"source\":\"itch\",\"name\":\"itch.io\"},\"installed\":true,\"running\":false}",
                game(2, "Desktop", null, true, null), game(3, "Doom", "steam", true, null));
        HomeModel model = model();
        ConsoleHomeAdapter adapter = adapter(model);
        for (ShelfAdapter.CardHolder poster : new ShelfAdapter.CardHolder[] {card(adapter, "shelf:store:itch", 0), card(adapter, "shelf:store:steam", 0)}) {
            assertEquals("no words and no glyph on the art", 0, visibleChips(poster.frame));
        }
        assertEquals("itch.io", HomeAmbience.factsOf(context, named(model, "Tetris")));
        assertEquals("Steam", HomeAmbience.factsOf(context, named(model, "Doom")));
        assertNull("an app of no store has nothing to say", HomeAmbience.factsOf(context, named(model, "Desktop")));
    }

    @Test
    public void theHerosLineSaysRunningAfterTheStore() throws Exception {
        tower(Collections.emptyList(), NativeApiFixtures.game("t-1", 1, "Portal", "steam:1", true));
        assertEquals("Steam · " + context.getString(R.string.console_badge_running), HomeAmbience.factsOf(context, named(model(), "Portal")));
    }

    @Test
    public void theHerosLineIncludesGenresPlaytimeAndLastPlayed() throws Exception {
        long nowMs = 1_700_000_000_000L;
        long twoHoursAgoSec = (nowMs / 1000L) - 7_200L;
        tower(Collections.emptyList(),
                "{\"install_id\":\"i1\",\"app_id\":1,\"title\":\"Hades\",\"game_id\":\"g1\","
                        + "\"store\":{\"source\":\"steam\",\"name\":\"Steam\"},\"installed\":true,\"running\":false,"
                        + "\"playtime_minutes\":150,\"last_played\":" + twoHoursAgoSec + "}");
        HomeModel.GameCard card = named(model(), "Hades");
        String line = HomeAmbience.factsOf(context, card, Arrays.asList("Action", "Roguelike", "Indie"), nowMs);
        assertEquals("Steam · Action · Roguelike · 2.5 h · " + PlayedWhen.of(context, twoHoursAgoSec * 1000L, nowMs), line);
        assertEquals("45 min", HomeAmbience.formatPlaytime(context, 45L));
        assertEquals("42 h", HomeAmbience.formatPlaytime(context, 2520L));
        assertNull(HomeAmbience.formatPlaytime(context, 0L));
    }

    /** "Steam 10", as the target has it: a TV's headings count their games too. */
    @Test
    public void aShelfOnATvCountsItsGames() throws Exception {
        String[] list = new String[23];
        for (int i = 0; i < list.length; i++) list[i] = game(i + 1, String.format("Game %02d", i), "steam", true, null);
        tower(Collections.emptyList(), list);
        assertEquals("23", shelf(adapter(model()), "shelf:store:steam").count.getText().toString());
    }

    private static HomeModel.GameCard named(HomeModel model, String title) {
        for (HomeModel.GameCard game : model.allGames) {
            if (game.title.equals(title)) return game;
        }
        throw new AssertionError(title);
    }

    private static int visibleChips(View view) {
        if (view.getVisibility() != View.VISIBLE) return 0;
        if (view instanceof android.widget.TextView && !(view instanceof com.limelight.ui.NoArtTile)) {
            android.widget.TextView text = (android.widget.TextView) view;
            if (text.length() > 0 || text.getCompoundDrawablesRelative()[0] != null) return 1;
        }
        int chips = 0;
        if (view instanceof android.view.ViewGroup) {
            android.view.ViewGroup group = (android.view.ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) chips += visibleChips(group.getChildAt(i));
        }
        return chips;
    }

    @Test
    public void aRunningGameHasTheLiveDotAndAStarredOneItsStar() throws Exception {
        tower(Collections.emptyList(), NativeApiFixtures.game("t-1", 1, "Portal", "steam:1", true));
        rig.repository.setFavourite("tower", "Tower", "t-1", 1, "Portal", true);
        ConsoleHomeAdapter adapter = adapter(model());
        ShelfAdapter.CardHolder portal = card(adapter, "shelf:store:steam", 0);
        assertEquals(View.VISIBLE, portal.badge.getVisibility());
        assertEquals(context.getString(R.string.console_badge_running), portal.badge.getText().toString());
        assertNotNull("Running has the green dot", portal.badge.getCompoundDrawablesRelative()[0]);
        assertEquals(View.VISIBLE, portal.star.getVisibility());
    }

    @Test
    public void aRowPastTwentyEndsInAnAllTileThatOpensAllGamesUnderItsFilter() throws Exception {
        String[] list = new String[23];
        for (int i = 0; i < list.length; i++) list[i] = game(i + 1, String.format("Game %02d", i), "steam", true, null);
        tower(Collections.emptyList(), list);
        ConsoleHomeAdapter adapter = adapter(model());
        assertEquals("twenty posters and the tile", HomeModel.ROW_CAP + 1, count(adapter, "shelf:store:steam"));
        ShelfAdapter.CardHolder tile = card(adapter, "shelf:store:steam", HomeModel.ROW_CAP);
        assertTrue(tile.tile);
        assertEquals("23", tile.allCount.getText().toString());
        assertEquals("Steam", tile.allName.getText().toString());
        assertEquals(View.VISIBLE, tile.allGlyph.getVisibility());
        assertEquals(context.getResources().getQuantityString(R.plurals.console_all_tile_description, 23, "Steam", 23),
                tile.itemView.getContentDescription().toString());
        tile.itemView.performClick();
        assertEquals(Collections.singletonList("store:steam"), opened);
    }

    @Test
    public void aRowOfTwentyHasNoTile() throws Exception {
        String[] list = new String[20];
        for (int i = 0; i < list.length; i++) list[i] = game(i + 1, "Game " + i, "steam", true, null);
        tower(Collections.emptyList(), list);
        assertEquals(20, count(adapter(model()), "shelf:store:steam"));
    }

    @Test
    public void aGameNotAddedSaysWhatAddingTakes() throws Exception {
        tower(Collections.singletonList("library.unadded"), game(1, "Portal", "steam", true, null), found("Hades", "epic"));
        HomeModel model = model();
        ShelfAdapter.CardHolder hades = card(adapter(model), "shelf:unadded", 0);
        assertFalse(model.row("shelf:unadded").cards.get(0).addable);
        assertEquals(context.getString(R.string.console_add_on_pc), hades.store.getText().toString());
        assertEquals("Hades", hades.imageText.getText().toString());
        assertTrue(hades.itemView.getContentDescription().toString()
                .contains(context.getString(R.string.console_add_on_pc)));
    }

    @Test
    public void aGameNotAddedOnAHostThatAddsSaysNotAdded() throws Exception {
        tower(Arrays.asList("library.unadded", "library.add"), game(1, "Portal", "steam", true, null), found("Hades", "epic"));
        HomeModel model = model();
        assertTrue(model.row("shelf:unadded").cards.get(0).addable);
        assertEquals(context.getString(R.string.console_chip_not_added),
                card(adapter(model), "shelf:unadded", 0).store.getText().toString());
    }

    @Test
    public void addingAGameAsksTheHostAndReturnsTheEntryItAdded() throws Exception {
        tower(Arrays.asList("library.unadded", "library.add"), found("Hades", "epic"));
        model();
        rig.transport.reply("tower", "library_add", ok("{\"install_id\":\"i9\",\"app_id\":9,\"title\":\"Hades\","
                + "\"game_id\":\"found:Hades\",\"added\":true}"));
        ComputerDetails tower = nativeHost("tower", "Tower", true);
        ConsoleSnapshot.AddedGame added = rig.repository.addToLibrary(tower, "found:Hades");
        assertNotNull(added);
        assertEquals(9, added.appId);
        assertEquals("i9", added.installId);
        assertEquals("tower|library_add", rig.transport.calls.get(rig.transport.calls.size() - 1));
        assertTrue(rig.transport.arguments.get(rig.transport.arguments.size() - 1).contains("found:Hades"));
        // The answer is one entry, never the library: what is saved stays the host's last library until a refresh.
        HomeModel saved = HomeModel.of(rig.repository.cached(Collections.singletonList(tower)),
                new HashSet<>(Collections.singletonList("tower")));
        assertEquals(1, saved.row("shelf:unadded").cards.size());
        assertEquals(1, saved.allGames.size());

        // The reload after an add reads the library, which now lists it.
        rig.transport.reply("tower", "library", ok(library("t2",
                "{\"install_id\":\"i9\",\"app_id\":9,\"title\":\"Hades\",\"game_id\":\"found:Hades\","
                        + "\"store\":{\"source\":\"epic\"},\"installed\":true,\"added\":true,\"running\":false}")));
        HomeModel fresh = model();
        assertNull(fresh.row("shelf:unadded"));
        assertEquals(9, fresh.row("shelf:store:epic").cards.get(0).appId);
    }

    @Test
    public void aHostThatAnswersAnAddWithItsLibraryStillGivesTheEntryAndNothingIsSaved() throws Exception {
        tower(Arrays.asList("library.unadded", "library.add"), found("Hades", "epic"));
        model();
        rig.transport.reply("tower", "library_add", ok(library("t2",
                "{\"install_id\":\"i9\",\"app_id\":9,\"title\":\"Hades\",\"game_id\":\"found:Hades\",\"added\":true}")));
        ComputerDetails tower = nativeHost("tower", "Tower", true);
        assertEquals(9, rig.repository.addToLibrary(tower, "found:Hades").appId);
        HomeModel saved = HomeModel.of(rig.repository.cached(Collections.singletonList(tower)),
                new HashSet<>(Collections.singletonList("tower")));
        assertNotNull(saved.row("shelf:unadded"));
    }

    @Test
    public void aGameNotAddedOnAHostThatDeniesLaunchIsAddedOnThePc() throws Exception {
        tower(Arrays.asList("library.unadded", "library.add"), found("Hades", "epic"));
        HomeModel model = HomeModel.of(rig.repository.refresh(Collections.singletonList(nativeHost("tower", "Tower", true))),
                new HashSet<>(Collections.singletonList("tower")), new HashSet<>(Collections.singletonList("tower")));
        assertFalse(model.row("shelf:unadded").cards.get(0).addable);
        assertEquals(context.getString(R.string.console_add_on_pc),
                card(adapter(model), "shelf:unadded", 0).store.getText().toString());

        ComputerDetails denied = nativeHost("tower", "Tower", true);
        denied.permission = ComputerDetails.PERMISSION_LIST;
        ComputerDetails allowed = nativeHost("pc", "PC", true);
        assertEquals(Collections.singleton("tower"), HomeModel.launchDenied(Arrays.asList(denied, allowed)));
    }

    @Test
    public void allGamesHasAChipPerSourceAndEachShowsItsGames() throws Exception {
        tower(Collections.singletonList("library.unadded"),
                game(1, "Portal", "steam", true, null), game(2, "Doom", "steam", false, null),
                game(3, "Hades", "epic", true, null), game(4, "Desktop", null, true, null), found("Celeste", "gog"));
        HomeModel model = model();
        List<String> chips = new ArrayList<>();
        for (HomeModel.Filter f : model.filters) chips.add(f.key + "=" + f.count);
        assertEquals(Arrays.asList("all=4", "installed=3", "not-installed=1", "games=3", "store:steam=2", "store:epic=1", "other=1", "unadded=1"), chips);
        assertEquals(Arrays.asList("Doom", "Portal"), titles(AllGamesActivity.cardsOf(model, "store:steam")));
        assertEquals(Arrays.asList("Desktop", "Hades", "Portal"), titles(AllGamesActivity.cardsOf(model, "installed")));
        assertEquals(Arrays.asList("Celeste"), titles(AllGamesActivity.cardsOf(model, "unadded")));
        assertEquals("Steam", AllGamesActivity.labelOf(context, AllGamesActivity.filterOf(model, "store:steam")).toString());
        assertEquals(context.getString(R.string.console_row_other),
                AllGamesActivity.labelOf(context, AllGamesActivity.filterOf(model, "other")).toString());
        assertNull(AllGamesActivity.filterOf(model, "store:gog"));
    }

    @Test
    public void allGamesFitsSixPostersAcrossATvAndFewerOnANarrowScreen() {
        assertEquals(6, AllGamesActivity.columnsFor(864, 144));
        assertEquals(6, AllGamesActivity.columnsFor(1800, 144));
        assertEquals(2, AllGamesActivity.columnsFor(300, 144));
        assertEquals(4, AllGamesActivity.columnsFor(600, 144));
    }

    @Test
    public void aGridSetsTheWidthOfItsCardsAndTheirCovers() throws Exception {
        tower(Collections.emptyList(), game(1, "Portal", "steam", true, null));
        HomeModel.GameCard portal = model().allGames.get(0);
        ShelfAdapter.Env env = new ShelfAdapter.Env(context, null, uuid -> null, null);
        env.cardWidthPx = 250;
        env.coverHeightPx = ShelfAdapter.coverHeight(context, true, 250);
        ShelfAdapter adapter = new ShelfAdapter(env);
        adapter.setItems("all-games", Collections.singletonList(new ShelfAdapter.Item(portal.key, portal, null)));
        FrameLayout parent = new FrameLayout(context);
        ShelfAdapter.CardHolder holder = adapter.onCreateViewHolder(parent, adapter.getItemViewType(0));
        adapter.onBindViewHolder(holder, 0);
        assertEquals(250, holder.itemView.getLayoutParams().width);
        int inset = context.getResources().getDimensionPixelSize(R.dimen.cover_inset);
        assertEquals((250 - 2 * inset) * 3 / 2, holder.itemView.findViewById(R.id.console_cover_frame).getLayoutParams().height);
        // A narrower screen: the holder already made takes the new width when bound again.
        env.cardWidthPx = 200;
        adapter.onBindViewHolder(holder, 0);
        assertEquals(200, holder.itemView.getLayoutParams().width);
    }

    /** Emulator run: All games on a phone had its cards touching, as each card's margin spilled past its column. */
    @Test
    public void aPhoneCardKeepsItsMarginsInsideItsSlot() {
        android.view.ViewGroup.MarginLayoutParams margins = new android.view.ViewGroup.MarginLayoutParams(0, 0);
        margins.leftMargin = 6;
        margins.rightMargin = 6;
        assertEquals(238, ShelfAdapter.innerWidth(250, margins));
        assertEquals(250, ShelfAdapter.innerWidth(250, new android.view.ViewGroup.LayoutParams(0, 0)));
    }

    /** On a phone a shelf's PC card and a grid's cover keep their layout margins, and the margins stay inside the slot. */
    @Test
    @Config(qualifiers = "w411dp-h891dp-xxhdpi")
    public void onAPhoneShelfCardsKeepTheirMarginsInsideTheirSlot() {
        assertCardsKeepTheirMarginsInsideTheirSlot();
    }

    /**
     * A TV's PC cards keep the same 8dp margin: the first starts on the 80dp edge the posters start on, with the
     * posters' 16dp gap between cards (TV screenshot), so the card is 16dp narrower than its slot.
     */
    @Test
    public void onATvThePcCardsStartOnTheEdgeAndKeepThePostersGap() {
        assertCardsKeepTheirMarginsInsideTheirSlot();
    }

    /** TV screenshot: a PC's monitor touched the card's left border; the inset keeps it inside the thumb. */
    @Test
    public void aPcCardsMonitorSitsInsideItsThumb() {
        View card = LayoutInflater.from(context).inflate(R.layout.console_card_host, null);
        View thumb = card.findViewById(R.id.console_thumb);
        int inset = context.getResources().getDimensionPixelSize(R.dimen.space_s);
        assertEquals(inset, thumb.getPaddingStart());
        assertEquals(inset, thumb.getPaddingTop());
    }

    private void assertCardsKeepTheirMarginsInsideTheirSlot() {
        ShelfAdapter.Env env = new ShelfAdapter.Env(context, null, uuid -> null, null);
        ShelfAdapter adapter = new ShelfAdapter(env);
        FrameLayout parent = new FrameLayout(context);
        int margin = context.getResources().getDimensionPixelSize(R.dimen.space_s);
        int hostSlot = context.getResources().getDimensionPixelSize(R.dimen.shelf_host_width);
        android.view.ViewGroup.MarginLayoutParams host = (android.view.ViewGroup.MarginLayoutParams)
                adapter.onCreateViewHolder(parent, ShelfAdapter.HOST).itemView.getLayoutParams();
        assertEquals(margin, host.getMarginStart());
        assertEquals(margin, host.getMarginEnd());
        assertEquals(hostSlot - 2 * margin, host.width);

        env.cardWidthPx = 250;
        android.view.ViewGroup.LayoutParams cover = adapter.onCreateViewHolder(parent, ShelfAdapter.COVER_GAME)
                .itemView.getLayoutParams();
        int sides = cover instanceof android.view.ViewGroup.MarginLayoutParams
                ? ((android.view.ViewGroup.MarginLayoutParams) cover).leftMargin
                        + ((android.view.ViewGroup.MarginLayoutParams) cover).rightMargin : 0;
        assertEquals("a cover's margins and width fill its slot", 250, cover.width + sides);
    }

    @Test
    public void theStarAndTheDotSitAtTheFootsEndAndNotInstalledAtItsStart() throws Exception {
        tower(Collections.emptyList(), game(1, "Portal", "steam", false, null));
        ShelfAdapter.CardHolder portal = card(adapter(model()), "shelf:store:steam", 0);
        // A cover's own title art is mostly at its top: nothing sits over it.
        View marks = (View) portal.star.getParent();
        assertEquals(R.id.console_marks, marks.getId());
        assertEquals(Gravity.BOTTOM | Gravity.END, ((FrameLayout.LayoutParams) marks.getLayoutParams()).gravity);
        assertSame("the dot sits beside the star", marks, portal.badge.getParent());
        assertEquals(Gravity.BOTTOM | Gravity.START, ((FrameLayout.LayoutParams) portal.store.getLayoutParams()).gravity);
    }

    private static List<String> titles(List<HomeModel.GameCard> cards) {
        List<String> titles = new ArrayList<>();
        for (HomeModel.GameCard card : cards) titles.add(card.title);
        return titles;
    }
}
