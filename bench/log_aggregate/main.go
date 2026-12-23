package main

import (
	"bufio"
	"fmt"
	"os"
	"strings"
)

const shortPayloadLimit = 23

func levelIndex(level string) int {
	switch level {
	case "INFO":
		return 0
	case "WARN":
		return 1
	case "ERROR":
		return 2
	case "DEBUG":
		return 3
	default:
		return -1
	}
}

func serviceIndex(service string) int {
	switch service {
	case "auth":
		return 0
	case "billing":
		return 1
	case "search":
		return 2
	case "ingest":
		return 3
	case "worker":
		return 4
	case "proxy":
		return 5
	case "cache":
		return 6
	case "mailer":
		return 7
	default:
		return -1
	}
}

func splitSpaces(line string) []string {
	raw := strings.Split(line, " ")
	out := raw[:0]
	for _, tok := range raw {
		if tok != "" {
			out = append(out, tok)
		}
	}
	return out
}

func main() {
	var lines int64
	var levels [4]int64
	var services [8]int64
	var errors5xx int64
	var shortCount int64
	var longCount int64
	var payloadBytes int64

	scanner := bufio.NewScanner(os.Stdin)
	for scanner.Scan() {
		parts := splitSpaces(scanner.Text())
		if len(parts) < 5 {
			continue
		}
		lines++
		if lvl := levelIndex(parts[1]); lvl >= 0 {
			levels[lvl]++
		}
		if svc := serviceIndex(parts[2]); svc >= 0 {
			services[svc]++
		}
		if len(parts[3]) > 0 && parts[3][0] == '5' {
			errors5xx++
		}
		plen := int64(len(parts[4]))
		payloadBytes += plen
		if plen <= shortPayloadLimit {
			shortCount++
		} else {
			longCount++
		}
	}
	if err := scanner.Err(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}

	fmt.Printf("lines: %d\n", lines)
	fmt.Printf("INFO: %d\n", levels[0])
	fmt.Printf("WARN: %d\n", levels[1])
	fmt.Printf("ERROR: %d\n", levels[2])
	fmt.Printf("DEBUG: %d\n", levels[3])
	fmt.Printf("auth: %d\n", services[0])
	fmt.Printf("billing: %d\n", services[1])
	fmt.Printf("search: %d\n", services[2])
	fmt.Printf("ingest: %d\n", services[3])
	fmt.Printf("worker: %d\n", services[4])
	fmt.Printf("proxy: %d\n", services[5])
	fmt.Printf("cache: %d\n", services[6])
	fmt.Printf("mailer: %d\n", services[7])
	fmt.Printf("5xx: %d\n", errors5xx)
	fmt.Printf("short: %d\n", shortCount)
	fmt.Printf("long: %d\n", longCount)
	fmt.Printf("payload_bytes: %d\n", payloadBytes)
}
