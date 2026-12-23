import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;

public class Main {
    private static final int SHORT_PAYLOAD_LIMIT = 23;

    private static int levelIndex(String level) {
        return switch (level) {
            case "INFO" -> 0;
            case "WARN" -> 1;
            case "ERROR" -> 2;
            case "DEBUG" -> 3;
            default -> -1;
        };
    }

    private static int serviceIndex(String service) {
        return switch (service) {
            case "auth" -> 0;
            case "billing" -> 1;
            case "search" -> 2;
            case "ingest" -> 3;
            case "worker" -> 4;
            case "proxy" -> 5;
            case "cache" -> 6;
            case "mailer" -> 7;
            default -> -1;
        };
    }

    private static ArrayList<String> splitSpaces(String line) {
        ArrayList<String> parts = new ArrayList<>(5);
        int n = line.length();
        int i = 0;
        while (i < n) {
            while (i < n && line.charAt(i) == ' ') {
                i++;
            }
            if (i >= n) {
                break;
            }
            int start = i;
            while (i < n && line.charAt(i) != ' ') {
                i++;
            }
            parts.add(line.substring(start, i));
        }
        return parts;
    }

    public static void main(String[] args) throws IOException {
        long lines = 0;
        long[] levels = new long[4];
        long[] services = new long[8];
        long errors5xx = 0;
        long shortCount = 0;
        long longCount = 0;
        long payloadBytes = 0;

        BufferedReader reader = new BufferedReader(
            new InputStreamReader(System.in, StandardCharsets.UTF_8)
        );
        String line;
        while ((line = reader.readLine()) != null) {
            ArrayList<String> parts = splitSpaces(line);
            if (parts.size() < 5) {
                continue;
            }
            lines++;
            int lvl = levelIndex(parts.get(1));
            if (lvl >= 0) {
                levels[lvl]++;
            }
            int svc = serviceIndex(parts.get(2));
            if (svc >= 0) {
                services[svc]++;
            }
            String status = parts.get(3);
            if (!status.isEmpty() && status.charAt(0) == '5') {
                errors5xx++;
            }
            int plen = parts.get(4).getBytes(StandardCharsets.UTF_8).length;
            payloadBytes += plen;
            if (plen <= SHORT_PAYLOAD_LIMIT) {
                shortCount++;
            } else {
                longCount++;
            }
        }

        System.out.println("lines: " + lines);
        System.out.println("INFO: " + levels[0]);
        System.out.println("WARN: " + levels[1]);
        System.out.println("ERROR: " + levels[2]);
        System.out.println("DEBUG: " + levels[3]);
        System.out.println("auth: " + services[0]);
        System.out.println("billing: " + services[1]);
        System.out.println("search: " + services[2]);
        System.out.println("ingest: " + services[3]);
        System.out.println("worker: " + services[4]);
        System.out.println("proxy: " + services[5]);
        System.out.println("cache: " + services[6]);
        System.out.println("mailer: " + services[7]);
        System.out.println("5xx: " + errors5xx);
        System.out.println("short: " + shortCount);
        System.out.println("long: " + longCount);
        System.out.println("payload_bytes: " + payloadBytes);
    }
}
