import com.blogspot.cdcsutils.lognote.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.concurrent.*;
import javax.swing.SwingUtilities;

public class ModelBench {
    static final long SEED = 0xcbf29ce484222325L;
    static final long PRIME = 1099511628211L;
    record Notice(int rows, long time) {}
    record Row(long id, String[] cells) {}
    final LogTableModel full, filtered;
    final BlockingQueue<Notice> notices = new LinkedBlockingQueue<>();

    ModelBench(MainUI ui) {
        full = ui.getMFullLogPanel().getMTableModel();
        filtered = ui.getMFilteredLogPanel().getMTableModel();
        if (!(full instanceof LogColumnTableModel) || full.getColumnCount() != 9)
            throw new IllegalStateException("enable VIEW_COLUMN_MODE with the default seven-column logcat format");
        filtered.addLogTableModelListener(event -> {
            if (event.getMDataChange() == LogTableModelEvent.EVENT_FILTERED)
                notices.add(new Notice(filtered.getRowCount(), System.nanoTime()));
        });
    }

    long awaitRows(int expected) throws Exception {
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(40);
        for (;;) {
            Notice n = notices.poll(Math.max(0, deadline - System.nanoTime()), TimeUnit.NANOSECONDS);
            if (n == null) throw new IllegalStateException("filtered view never published " + expected + " rows");
            if (n.rows == expected) return n.time;
        }
    }

    static long id(LogTableModel model, int at) {
        return Long.parseLong(model.getValueAt(at, 0).toString().trim());
    }

    static Row[] page(LogTableModel model, int start, int count) {
        Row[] rows = new Row[Math.min(count, model.getRowCount() - start)];
        for (int i = 0; i < rows.length; i++) {
            String[] cells = new String[7];
            for (int c = 0; c < cells.length; c++)
                cells[c] = (String) model.getValueAt(start + i, c + 2);
            rows[i] = new Row(id(model, start + i), cells);
        }
        return rows;
    }

    static long digest(long h, Row[] rows) {
        for (Row row : rows) {
            h = (h ^ row.id) * PRIME;
            for (String cell : row.cells) {
                for (byte b : cell.getBytes(StandardCharsets.UTF_8)) h = (h ^ (b & 255)) * PRIME;
                h = (h ^ 256) * PRIME;
            }
        }
        return h;
    }

    void clear(String empty) throws Exception {
        notices.clear();
        SwingUtilities.invokeAndWait(() -> {
            filtered.setMFilterLevel(LogTableModel.LEVEL_VERBOSE);
            full.setLogFile(empty);
            full.loadItems(false);
            filtered.loadItems(false);
        });
        awaitRows(0);
    }

    void measure(String file, int total, int kept, int delayMs, boolean report) throws Exception {
        notices.clear();
        long[] result = new long[3];
        long start = System.nanoTime();
        SwingUtilities.invokeAndWait(() -> {
            full.setLogFile(file);
            full.loadItems(false);
            result[0] = System.nanoTime() - start;
            if (full.getRowCount() != total) throw new AssertionError("wrong full count " + full.getRowCount());
            Row[] first = page(full, 0, 200);
            if (first.length != Math.min(200, total) || first[first.length-1].id != first.length - 1)
                throw new AssertionError("wrong first page");
            result[1] = System.nanoTime() - start;
            result[2] = digest(SEED, first);
            filtered.setLogFile(file);
            filtered.loadItems(false);
        });
        awaitRows(total);
        Thread.sleep(delayMs);
        long filterStart = System.nanoTime();
        SwingUtilities.invokeAndWait(() -> filtered.setMFilterLevel(LogTableModel.LEVEL_INFO));
        long filterTime = awaitRows(kept) - filterStart;
        SwingUtilities.invokeAndWait(() -> {
            long state = 1, pageHash = SEED, rowHash = SEED;
            long[] times = new long[100];
            for (int i = 0; i < times.length; i++) {
                state = state * 6364136223846793005L + 1;
                int rank = (int) Long.remainderUnsigned(state, kept);
                long before = System.nanoTime();
                Row[] rows = page(filtered, rank, 20);
                times[i] = System.nanoTime() - before;
                pageHash = digest(pageHash, rows);
            }
            for (int i = 0; i < kept; i++) rowHash = (rowHash ^ id(filtered, i)) * PRIME;
            Arrays.sort(times);
            if (report) System.out.printf("RESULT %d %d %d %d %d %d %d %s %s %s%n",
                total, kept, result[1], result[0], filterTime, times[49], times[94],
                Long.toUnsignedString(rowHash), Long.toUnsignedString(pageHash), Long.toUnsignedString(result[2]));
        });
    }

    public static void main(String[] args) {
        try {
            ModelBench[] b = new ModelBench[1];
            SwingUtilities.invokeAndWait(() -> b[0] = new ModelBench(MainUI.Companion.getInstance()));
            String path = Path.of(args[0]).toAbsolutePath().toString();
            String empty = Path.of(args[4]).toAbsolutePath().toString();
            int total = Integer.parseInt(args[1]), kept = Integer.parseInt(args[2]);
            b[0].measure(path, total, kept, 0, false);
            b[0].clear(empty);
            b[0].measure(path, total, kept, Integer.parseInt(args[3]), true);
            System.exit(0);
        } catch (Throwable e) {
            e.printStackTrace();
            System.exit(1);
        }
    }
}
